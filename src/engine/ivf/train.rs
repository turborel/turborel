//! \[DESIGN\] Training an IVF index (vector_standard §10.4, §10.6,
//! R7.2, R10.10). A sample of its live vectors is drawn, and seeded
//! k-means runs on it. Its lists are written anew from every live entry,
//! and its tombstones are left behind. All this runs with no lock held, as
//! the metric and codec run (R-ERR-4). Then, holding the index, the new
//! state is put in place if no change came meanwhile, and the meta page is
//! written to name it. A bulk load trains at once on the entries given.
//! Its k-means and the choice of each entry's list measure their distances
//! on the threads a `Spread` gives (RULES.md D1569), and the lists are
//! written on the calling thread in the order the entries came.

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use super::calibrate::{least_keys, query_key, training_sample};
use super::lists::{self, Layout};
use super::open::{free_state, used};
use super::write::{Found, floats_of};
use super::{
    Centres, Config, F32_BYTES, Inner, Ivf, MAX_LISTS, MIN_LISTS, RETRAIN_GROWTH, Retired, Shape, State, TRAIN_PER_LIST, kmeans,
    meta_bytes, write_centres,
};
use crate::disk::pager::PageId;
use crate::engine::hnsw::random::{Rng, vector_hash};
use crate::engine::hnsw::{Codec, Metric, NO_PAGE, SAMPLE_MOST, grow};
use crate::engine::spread::{Alone, Spread};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::{Xxh3Map, Xxh3Set};
use crate::memory::Reservation;
use crate::sync::{lock, lock_builtin, read, write};

/// \[DESIGN\] Tombstones are dropped once they exceed one entry in five
/// (R10.10's 20%).
const DEAD_SHARE: u64 = 5;

/// The copies of each entry's vector a build's training holds at once,
/// as it is taken and then copied in the order of rows (`live_sorted`).
const HELD_COPIES: usize = 2;

/// A training sample, the lists to train and the vectors sampled before
/// the queries were held out, the codec now, and the room the sample
/// holds of the memory budget. The room is given back only when the
/// sample is dropped.
type Sampled = (Vec<f32>, (usize, usize), Option<Arc<dyn Codec>>, Reservation);

/// Vectors, one after another, and the row of each.
type Entries = (Vec<f32>, Vec<u64>);

/// A rebuild's buffers. They hold an entry's stored bytes, the vector
/// they stand for, a decoded vector and a page.
struct Carry {
    payload: Vec<u8>,
    stored: Vec<f32>,
    v: Vec<f32>,
    buf: Vec<u8>,
}

/// Where a rebuilt state's least probes of each accuracy come from.
pub(super) enum Probes<'a> {
    /// Those given, as the log holds them or the state it replaces kept.
    Given(Vec<u32>),
    /// Measured of its lists once written, on a spread's threads
    /// (`calibrate.rs`).
    Measured(&'a dyn Spread),
}

/// Where a rebuild's entries come from.
pub(super) enum Source<'a> {
    /// The live entries of an index's lists.
    Lists(&'a Shape),
    /// Vectors, `dims` each, their rows, and the list of each with its
    /// code, if the index keeps codes.
    Flat(&'a [f32], &'a [u64], &'a [(usize, Vec<u8>)]),
}

impl Inner {
    /// The lists an index of `live` rows trains. It is the count set, else
    /// sqrt(N) and at least `MIN_LISTS`.
    pub(super) fn target_lists(&self, live: u64) -> usize {
        let set = self.tuning.lists.load(Relaxed);
        let auto = usize::try_from(live).unwrap_or(usize::MAX).isqrt().max(MIN_LISTS);
        if set == 0 { auto } else { set }.min(MAX_LISTS)
    }

    /// The configuration its meta page keeps.
    fn config(&self) -> Config {
        Config { dims: self.dims, lists: 0, probes: 0, sample_per_list: 1, seed: self.seed, rerank: false }
    }
}

impl Ivf {
    /// Whether maintenance is due. It is due for the training due
    /// (`training_due`), and while a state it trained is not yet logged.
    pub fn maintenance_due(&self) -> bool {
        self.training_due().is_some() || self.unlogged()
    }

    /// The training due, if any, and whether it trains anew. It trains
    /// anew with enough rows to train, growth past fourfold, tombstones
    /// past a fifth, or a changed count of lists. Following a log another
    /// replica writes, it trains nothing, and only writes its lists again
    /// of the centroids it has once tombstones pass a fifth (RULES.md
    /// D1580).
    fn training_due(&self) -> Option<bool> {
        let inner = &*self.inner;
        let Ok(state) = read(&inner.state) else { return None };
        let untrained = untrained((state.live, state.trained_on));
        let grown = state.trained_on > 0 && state.live >= state.trained_on.saturating_mul(RETRAIN_GROWTH);
        let dead = state.dead > 0 && state.dead.saturating_mul(DEAD_SHARE) > state.live.saturating_add(state.dead);
        let set = inner.tuning.lists.load(Relaxed);
        let relisted = state.trained_on > 0 && set != 0 && set != state.target;
        if inner.following.load(Acquire) {
            return dead.then_some(false);
        }
        (untrained || grown || dead || relisted).then_some(true)
    }

    /// Does the maintenance due, and whether it did any.
    ///
    /// # Errors
    ///
    /// The buffer pool's; the quantizer's; -918 if the budget refuses the
    /// sample; the index stands as it was then.
    pub fn maintain(&self) -> Result<bool> {
        let Some(anew) = self.training_due() else { return Ok(false) };
        let inner = &*self.inner;
        let (old, changes, counts) = {
            let state = read(&inner.state)?;
            (Arc::clone(&state.shape), state.changes, (state.live, state.trained_on))
        };
        let (centres, target) =
            if anew { self.trained_anew(&old, counts)? } else { ((old.centroids.clone(), old.codec.clone()), read(&inner.state)?.target) };
        // Trained anew, its probes are measured again; else it keeps them.
        let probes = if anew { Probes::Measured(&Alone) } else { Probes::Given(old.probes.clone()) };
        // Built with no lock held, as the metric and codec run (R-ERR-4),
        // from the lists of the shape sampled, whose pages it keeps.
        let mut built = self.rebuild(centres, &Source::Lists(&old), probes)?;
        built.target = target;
        let mut state = write(&inner.state)?;
        if state.changes != changes || !Arc::ptr_eq(&state.shape, &old) {
            drop(state);
            // It changed meanwhile. The new lists are let go, never named
            // by the meta page, and maintenance stays due for the next try.
            // A failed free leaks pages only.
            let _ = free_state(&inner.pool, inner.file, &built);
            return Ok(false);
        }
        self.swap(&mut state, built)?;
        if !anew {
            // Its centroids are those the log holds already.
            inner.logged.store(state.generation, Release);
        }
        Ok(true)
    }

    /// Centroids and a codec trained anew on a sample of `old`'s lists, of
    /// an index of `counts` live entries and rows trained on, and the lists
    /// trained for.
    ///
    /// # Errors
    ///
    /// As `maintain`.
    fn trained_anew(&self, old: &Shape, counts: (u64, u64)) -> Result<(Centres, usize)> {
        let inner = &*self.inner;
        let (flat, (target, sampled), codec, held) = self.sampled(old, counts)?;
        let (dims, flat) = (inner.dims, Arc::new(flat));
        let lists = target.min(sampled.checked_div(TRAIN_PER_LIST).unwrap_or(0)).max(1);
        // Maintenance runs as a job of its own, on its one thread.
        let centroids = if lists > 1 { kmeans::train(&inner.metric, &flat, (dims, lists), inner.seed, &Alone)? } else { Vec::new() };
        let codec = match (codec, inner.quantizer.as_ref().filter(|_| !flat.is_empty())) {
            (Some(codec), _) => Some(codec),
            (None, Some(quantizer)) => Some(quantizer.train(&flat, dims, inner.seed)?),
            (None, None) => None,
        };
        drop((flat, held));
        Ok(((centroids, codec), target))
    }

    /// \[DESIGN\] (RULES.md D1565, D1580) Trains it as a build beside
    /// writers ends, if it is untrained, keeps full vectors and holds
    /// enough live entries to train. Its live entries are taken in the
    /// order of their rows and vectors, whatever order the fill's workers
    /// added them in, and trained on as a whole load trains on them, its
    /// passes and each entry's list run by `spread`. So a build trains the
    /// same index at any degree. A database following a log trains
    /// nothing. Whether it trained. A change meanwhile lets the work go,
    /// and maintenance trains it later. What it trained is logged after its
    /// definition (`db/trained.rs`).
    ///
    /// # Errors
    ///
    /// As `load`.
    pub fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        let inner = &*self.inner;
        let (old, changes, counts) = {
            let state = read(&inner.state)?;
            (Arc::clone(&state.shape), state.changes, (state.live, state.trained_on))
        };
        if !untrained(counts) || old.codec.is_some() || inner.following.load(Acquire) {
            return Ok(false);
        }
        let (entries, held) = self.live_sorted(&old)?;
        let built = self.trained_whole(entries, spread)?;
        drop(held);
        let mut state = write(&inner.state)?;
        if state.changes != changes || !Arc::ptr_eq(&state.shape, &old) {
            drop(state);
            // Unpublished; a failed free leaks pages only.
            let _ = free_state(&inner.pool, inner.file, &built);
            return Ok(false);
        }
        self.swap(&mut state, built)?;
        Ok(true)
    }

    /// Every live entry of `shape`'s lists, which keep full vectors, as its
    /// vector, one after another, and its row, in the order of rows and
    /// then vector hashes, an entry counted twice given twice, with the
    /// room they hold of the memory budget.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget refuses them, and the buffer pool's.
    fn live_sorted(&self, shape: &Shape) -> Result<(Entries, Reservation)> {
        let inner = &*self.inner;
        let dims = inner.dims;
        let mut held = inner.budget.reserve(0, "an IVF index's entries trained in its build")?;
        let (mut taken, mut found, mut buf, mut v) = (Vec::new(), Vec::new(), Vec::new(), vec![0.0_f32; dims]);
        for head in &shape.heads {
            lists::walk(&inner.pool, inner.file, (*head, shape.layout.width), &mut buf, &mut |_, _, e| {
                let Some((row, count, hash)) = lists::fields(e).filter(|f| f.1 > 0) else { return Ok(()) };
                held.resize(held.bytes().saturating_add(size_of_val(v.as_slice()).saturating_mul(HELD_COPIES)))?;
                decoded(shape, e.get(lists::ENTRY_HEAD..).unwrap_or_default(), &mut v);
                found.push((row, hash, count, taken.len()));
                taken.extend_from_slice(&v);
                Ok(())
            })?;
        }
        found.sort_unstable();
        let (mut flat, mut rows) = (Vec::with_capacity(taken.len()), Vec::with_capacity(found.len()));
        for (row, _, count, at) in found {
            for _ in 0..count {
                flat.extend_from_slice(taken.get(at..at.saturating_add(dims)).unwrap_or_default());
                rows.push(row);
            }
        }
        Ok(((flat, rows), held))
    }

    /// A sample of the live vectors, as stored, at most the target lists'
    /// sample and `SAMPLE_MOST`, by reservoir sampling seeded, less the
    /// queries its probes will be measured by; the lists to train and the
    /// vectors sampled with the queries; the codec now; the sample's room. Read from `state`'s lists, of an index of
    /// `live` entries trained on `trained_on`, with no lock held.
    fn sampled(&self, state: &Shape, (live, trained_on): (u64, u64)) -> Result<Sampled> {
        let inner = &*self.inner;
        let target = inner.target_lists(live);
        let most = target.saturating_mul(inner.tuning.sample_per_list.load(Relaxed)).min(SAMPLE_MOST);
        let held = inner.budget.reserve(most.saturating_mul(inner.dims).saturating_mul(F32_BYTES), "an IVF index's training sample")?;
        let mut rng = Rng::new(inner.seed ^ trained_on);
        let (mut flat, mut seen, mut buf, mut v) = (Vec::new(), 0_usize, Vec::new(), vec![0.0_f32; inner.dims]);
        let (dims, mut keys, mut queries) = (inner.dims, Vec::new(), Vec::new());
        for head in &state.heads {
            lists::walk(&inner.pool, inner.file, (*head, state.layout.width), &mut buf, &mut |_, _, e| {
                let Some((row, _, hash)) = lists::fields(e).filter(|f| f.1 > 0) else { return Ok(()) };
                let key = query_key(inner.seed, row, hash);
                least_keys(&mut queries, key);
                decoded(state, e.get(lists::ENTRY_HEAD..).unwrap_or_default(), &mut v);
                seen = seen.saturating_add(1);
                if flat.len() < most.saturating_mul(dims) {
                    flat.extend_from_slice(&v);
                    keys.push(key);
                    return Ok(());
                }
                // Reservoir sampling (Vitter's Algorithm R). The n-th
                // vector replaces one kept with probability most / n.
                let j = rng.below(seen);
                if j < most {
                    let slot = flat.get_mut(j.saturating_mul(dims)..j.saturating_add(1).saturating_mul(dims)).unwrap_or_default();
                    slot.iter_mut().zip(&v).for_each(|(s, x)| *s = *x);
                    keys.get_mut(j).into_iter().for_each(|k| *k = key);
                }
                Ok(())
            })?;
        }
        // The queries its probes are measured by are held out (`calibrate.rs`).
        // The lists trained are those the whole sample could train.
        let kept = flat.chunks_exact(dims.max(1)).zip(&keys).filter(|(_, k)| queries.binary_search(k).is_err());
        let trained = kept.flat_map(|(vector, _)| vector.iter().copied()).collect();
        Ok((trained, (target, keys.len()), state.codec.clone(), held))
    }

    /// A new state of `centroids`' lists, coded by `codec`, holding the
    /// entries of `source`, its least probes of each accuracy `probes`;
    /// its pages freed if it fails.
    pub(super) fn rebuild(&self, (centroids, codec): Centres, source: &Source<'_>, probes: Probes<'_>) -> Result<State> {
        let inner = &*self.inner;
        let (pool, file) = (&*inner.pool, inner.file);
        let layout = Layout::new(pool, file, codec.as_ref().map_or(inner.dims.saturating_mul(F32_BYTES), |c| c.code_bytes()))?;
        let mut state = State {
            shape: Arc::new(Shape::new(centroids, codec, layout)),
            lists: Vec::new(),
            directory: Vec::new(),
            centres: PageId(NO_PAGE),
            trained_on: 0,
            target: 1,
            live: 0,
            dead: 0,
            locate: Xxh3Map::default(),
            collided: Xxh3Set::default(),
            changes: 0,
            generation: 0,
        };
        let filled = (|| {
            for _ in 0..state.shape.centroids.len().checked_div(inner.dims).unwrap_or(0).max(1) {
                state.lists.push(lists::new_list(pool, file)?);
            }
            // Its lists' first pages are fixed now; nothing shares the
            // shape yet, so it is changed in place.
            if let Some(shape) = Arc::get_mut(&mut state.shape) {
                shape.headed(state.lists.iter().map(|l| l.head).collect());
            }
            state.directory = lists::write_directory(pool, file, &state.shape.layout, &state.lists)?;
            self.fill(&mut state, source)?;
            state.trained_on = if state.shape.centroids.is_empty() { 0 } else { state.live };
            let measured = match probes {
                Probes::Given(given) => given,
                Probes::Measured(spread) => self.calibrated(&state, spread)?,
            };
            if let Some(shape) = Arc::get_mut(&mut state.shape) {
                shape.probes = measured;
            }
            let shape = &*state.shape;
            state.centres = write_centres(pool, file, (&shape.centroids, shape.codec.as_ref()), &shape.probes)?;
            lists::rewrite_directory(pool, file, (&state.shape.layout, &state.directory), &state.lists)
        })();
        if let Err(error) = filled {
            // Nothing refers to the new pages; a failed free leaks pages only.
            let _ = free_state(pool, file, &state);
            return Err(error);
        }
        Ok(state)
    }

    /// Adds `source`'s entries to `state`, new.
    fn fill(&self, state: &mut State, source: &Source<'_>) -> Result<()> {
        let inner = &*self.inner;
        let mut c = Carry { payload: Vec::new(), stored: Vec::new(), v: vec![0.0_f32; inner.dims], buf: Vec::new() };
        let mut page = Vec::new();
        match source {
            Source::Flat(flat, rows, placed) => {
                for ((vector, row), (at, code)) in flat.chunks_exact(inner.dims).zip(rows.iter()).zip(placed.iter()) {
                    if state.shape.codec.is_some() {
                        // Encoded as it was placed, on the fill's workers.
                        c.payload.clear();
                        c.payload.extend_from_slice(code);
                        decoded(&state.shape, code, &mut c.v);
                        c.stored.clear();
                        c.stored.extend_from_slice(&c.v);
                    } else {
                        state.shape.payload(vector, (&mut c.payload, &mut c.stored));
                    }
                    self.add_to(state, (*row, 1, vector_hash(vector)), (&c.payload, &c.stored, *at), &mut c.buf)?;
                }
            }
            Source::Lists(from) => {
                let same = codecs_match(from.codec.as_ref(), state.shape.codec.as_ref());
                for head in &from.heads {
                    lists::walk(&inner.pool, inner.file, (*head, from.layout.width), &mut page, &mut |_, _, e| {
                        self.carry((state, from, same), e, &mut c)
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Adds the live entry `e` of `old`'s lists to `state`. Its stored
    /// bytes are kept if the two store alike (`same`), else its vector is
    /// stored again by `state`'s codec.
    fn carry(&self, (state, old, same): (&mut State, &Shape, bool), e: &[u8], c: &mut Carry) -> Result<()> {
        let Some((row, count, hash)) = lists::fields(e).filter(|f| f.1 > 0) else { return Ok(()) };
        let bytes = e.get(lists::ENTRY_HEAD..).unwrap_or_default();
        if same {
            c.payload.clear();
            c.payload.extend_from_slice(bytes);
            decoded(&state.shape, bytes, &mut c.v);
            c.stored.clear();
            c.stored.extend_from_slice(&c.v);
        } else {
            decoded(old, bytes, &mut c.v);
            state.shape.payload(&c.v, (&mut c.payload, &mut c.stored));
        }
        self.add(state, (row, count, hash), (&c.payload, &c.stored), &mut c.buf)
    }

    /// Adds an entry, counted `count`, to the new `state`, in the list of
    /// the centroid nearest its stored vector.
    fn add(&self, state: &mut State, entry: (u64, u32, u64), (payload, stored): (&[u8], &[f32]), buf: &mut Vec<u8>) -> Result<()> {
        let at = state.shape.assign(&self.inner.metric, stored);
        self.add_to(state, entry, (payload, stored, at), buf)
    }

    /// Adds an entry, counted `count`, to list `at` of the new `state`. An
    /// entry it holds already is counted on, as a load of one pair twice
    /// needs.
    fn add_to(
        &self,
        state: &mut State,
        (row, count, hash): (u64, u32, u64),
        (payload, stored, at): (&[u8], &[f32], usize),
        buf: &mut Vec<u8>,
    ) -> Result<()> {
        let inner = &*self.inner;
        let pages = (&*inner.pool, inner.file);
        if let Some(Found { page, slot, .. }) = state.find(pages, (row, hash, payload), at, buf)? {
            for _ in 0..count {
                lists::count(pages.0, pages.1, (&state.shape.layout, page, slot), true)?;
            }
            return Ok(());
        }
        let reach = state.shape.reach(&inner.metric, at, stored);
        state.append_new(pages, (row, count, hash), (payload, stored, reach), at)
    }

    /// Makes `built` the index's state. Its memory is reserved, and the
    /// meta page is written to name it. Then the old state's pages are
    /// freed.
    pub(super) fn swap(&self, state: &mut State, mut built: State) -> Result<()> {
        let inner = &*self.inner;
        let (pool, file) = (&*inner.pool, inner.file);
        let config = inner.config();
        let names = (inner.metric.name(), inner.quantizer.as_ref().map(|q| q.name()));
        let published = (|| {
            let mut memory = lock(&inner.memory)?;
            let before = memory.1;
            grow(&mut memory, used(&built))?;
            let written = pool.write(file, inner.meta).map(|mut page| *page = meta_bytes(&config, names, &built));
            memory.1 = if written.is_ok() { used(&built) } else { before };
            written
        })();
        if let Err(error) = published {
            // As in `rebuild`, the meta page still names the old state.
            let _ = free_state(pool, file, &built);
            return Err(error);
        }
        built.generation = state.generation.saturating_add(1);
        let old = std::mem::replace(state, built);
        // The meta page names the new state. The old one's pages are freed
        // once no search reads them, when the last holder of its shape lets
        // it go. That holder may be this one.
        let retired = Retired { pool: Arc::clone(&inner.pool), file, directory: old.directory.clone(), centres: old.centres };
        *lock_builtin(&old.shape.retired) = Some(retired);
        drop(old);
        Ok(())
    }

    /// Adds every entry of `entries` to the empty index, which nothing else
    /// reads or writes meanwhile. It trains on them at once if they are
    /// enough, else it stays one list. Its distances are measured on
    /// `spread`'s threads.
    ///
    /// # Errors
    ///
    /// As `insert`, `maintain` and `Spread::each`; the entries' own.
    pub fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        let inner = &*self.inner;
        let mut held = inner.budget.reserve(0, "an IVF index's load")?;
        let (mut flat, mut rows) = (Vec::new(), Vec::new());
        for entry in entries {
            let (vector, row) = entry?;
            inner.metric.check(&vector, inner.dims)?;
            held.resize(held.bytes().saturating_add(size_of_val(vector.as_slice())))?;
            flat.extend_from_slice(&vector);
            rows.push(row);
        }
        // A database following a log trains nothing of its own; the log
        // gives what its primary trained (RULES.md D1580).
        if rows.len() < MIN_LISTS.saturating_mul(TRAIN_PER_LIST) || inner.following.load(Acquire) {
            return flat.chunks_exact(inner.dims).zip(rows).try_for_each(|(v, row)| self.insert(v, row));
        }
        let changes = read(&inner.state)?.changes;
        // Built with no lock held (R-ERR-4), then put in place.
        let built = self.trained_whole((flat, rows), spread)?;
        drop(held);
        let mut state = write(&inner.state)?;
        if state.changes != changes {
            drop(state);
            // Unpublished; a failed free leaks pages only.
            let _ = free_state(&inner.pool, inner.file, &built);
            return Err(SqlError::new(Code::Api, "[DESIGN] an IVF index was written to during its load"));
        }
        self.swap(&mut state, built)
    }

    /// A new state trained on the vectors of `flat`, `dims` each, holding
    /// each with its row of `rows`, in that order. A sample of them trains
    /// the centroids and the quantizer's codec, if it has one, and each
    /// vector's list and code are found, all on `spread`'s threads. Its
    /// pages are freed if it fails.
    ///
    /// # Errors
    ///
    /// As `load`.
    fn trained_whole(&self, (flat, rows): Entries, spread: &dyn Spread) -> Result<State> {
        let inner = &*self.inner;
        let target = inner.target_lists(u64::try_from(rows.len()).unwrap_or(u64::MAX));
        let picked = Arc::new(training_sample(&flat, &rows, (inner.dims, inner.seed)));
        let lists = target.min(rows.len().checked_div(TRAIN_PER_LIST).unwrap_or(1)).max(1);
        let centroids = kmeans::train(&inner.metric, &picked, (inner.dims, lists), inner.seed, spread)?;
        let codec = inner.quantizer.as_ref().map(|q| q.train_spread(&picked, inner.dims, inner.seed, spread)).transpose()?;
        drop(picked);
        let flat = Arc::new(flat);
        let placed = placed(&inner.metric, (&centroids, codec.as_ref()), (&flat, inner.dims), spread)?;
        let mut built = self.rebuild((centroids, codec), &Source::Flat(&flat, &rows, &placed), Probes::Measured(spread))?;
        built.target = target;
        Ok(built)
    }
}

/// The list of each vector of `flat`, `dims` each, among `centroids`, as
/// `Shape::payload` then `Shape::assign` choose it, coded by `codec` if
/// given, with its code (empty if none). The vectors are measured and
/// encoded on `spread`'s threads.
///
/// # Errors
///
/// As `Spread::each`.
fn placed(
    metric: &Metric,
    (centroids, codec): (&[f32], Option<&Arc<dyn Codec>>),
    (flat, dims): (&Arc<Vec<f32>>, usize),
    spread: &dyn Spread,
) -> Result<Vec<(usize, Vec<u8>)>> {
    let lists = centroids.len().checked_div(dims).unwrap_or(0);
    let (m, c, codec) = (metric.clone(), centroids.to_vec(), codec.cloned());
    crate::engine::spread::per_point(spread, (flat, dims), lists, move |v| match &codec {
        None => (kmeans::nearest(&m, &c, dims, v).0, Vec::new()),
        Some(codec) => {
            let mut payload = vec![0_u8; codec.code_bytes()];
            codec.encode(v, &mut payload);
            let mut stored = vec![0.0_f32; v.len()];
            codec.decode(&payload, &mut stored);
            (kmeans::nearest(&m, &c, dims, &stored).0, payload)
        }
    })
}

/// Whether an index of `live` entries, trained on `trained_on` rows, is
/// untrained and holds enough to train, `MIN_LISTS` lists of
/// `TRAIN_PER_LIST` each.
fn untrained((live, trained_on): (u64, u64)) -> bool {
    let rows = u64::try_from(MIN_LISTS.saturating_mul(TRAIN_PER_LIST)).unwrap_or(u64::MAX);
    trained_on == 0 && live >= rows
}

/// The vector an entry's stored bytes stand for in `state`, into `out`.
pub(super) fn decoded(state: &Shape, bytes: &[u8], out: &mut [f32]) {
    match &state.codec {
        Some(codec) => codec.decode(bytes, out),
        None => floats_of(bytes, out),
    }
}

/// Whether two states store entries alike. They do if neither is coded,
/// or both share one codec.
fn codecs_match(a: Option<&Arc<dyn Codec>>, b: Option<&Arc<dyn Codec>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (Some(_), None) | (None, Some(_)) => false,
    }
}
