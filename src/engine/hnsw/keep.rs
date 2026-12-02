//! \[DESIGN\] Keeping an HNSW index. This writes its image (`save`), loads
//! it in bulk, maintains it, and frees its pages when it is dropped.
//! Maintenance follows vector_standard's §10.6 and R10.10.
//! Tombstones are repaired and dropped once they exceed a fifth of the
//! nodes. A quantizer is trained once enough rows are in. A long change
//! log is folded into a new image.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, RwLockReadGuard};

use super::chain::{Reader as ChainReader, Tail, Writer as ChainWriter, free_pages};
use super::graph::{Graph, NONE};
use super::linked;
use super::log::{MEMORY_STEP, grow};
use super::random::{Rng, vector_hash};
use super::view::{TRIES, contended};
use super::{Config, Hnsw, fence, image, meta_bytes};
use crate::disk::pager::PageId;
use crate::engine::spread::{Alone, Piece, Spread, per_point};
use crate::error::{Code, Result, SqlError};
use crate::memory::Reservation;
use crate::sync::{lock, read, write};

/// \[DESIGN\] (RULES.md D1569) The distances a node's code measures, as
/// its pieces of the encoding are cut (`spread::per_point`). A PQ code
/// measures each subspace against its 256 centroids, about as much work as
/// 256 whole distances, so a piece is 64 nodes, as DiskANN's encoding is
/// cut by the same derivation (`engine/diskann/codes.rs`).
const ENCODE_MEASURES: usize = 256;
/// \[DESIGN\] Tombstones are dropped past one node in five (R10.10's 20%).
const DEAD_SHARE: usize = 5;
/// Whether `graph`'s tombstones exceed R10.10's 20% of its nodes.
fn tombstones_due(graph: &Graph) -> bool {
    graph.dead() > 0 && graph.dead().saturating_mul(DEAD_SHARE) > graph.len()
}

/// \[DESIGN\] The fewest log records past which maintenance writes a new
/// image, so a small index does not write one a change.
const LOG_LEAST: u64 = 4_096;
/// \[DESIGN\] Past a quarter of the nodes, the log is folded into an
/// image, as replaying it would cost more than reading them.
const LOG_SHARE: u64 = 4;
/// \[DESIGN\] The most vectors a codec is trained on, the default sample of
/// vector_standard's R7.2.
pub const SAMPLE_MOST: usize = 100_000;
/// \[DESIGN\] (RULES.md D1569) The inserts a piece of a load on many
/// threads takes. An insert of a graph of 200,000 vectors of 16
/// dimensions is about 0.3 ms, so a piece is about 10 ms, thousands of
/// times what taking one costs, and such a load is over 6,000 pieces, so
/// every thread has pieces to its end. As DiskANN's batched pass takes its
/// searches 32 at a time (`engine/diskann/batched.rs`).
const LINK_PIECE: usize = 32;

impl Hnsw {
    /// Writes its image to new pages and starts an empty log, the meta
    /// page naming them written last; the old pages freed after.
    ///
    /// # Errors
    ///
    /// The buffer pool's. The old image and log then stand.
    pub fn save(&self) -> Result<()> {
        let inner = &*self.inner;
        let (graph, codec) = self.codec_bytes()?;
        // No node is appended as the image is written, so each whose record
        // the old log held is in it. Lists may change beside it, and each
        // is read as some writer left it.
        let _appends = graph.hashes();
        let mut log = lock(&inner.log)?;
        // The deltas made are logged first, so the image holds each of
        // them its sequence counts (RULES.md D1584). The queue is held
        // until the image is written, so a list changed meanwhile has its
        // delta waiting, its writer holding its lock, and the image holds
        // at most that one change of it, which its delta passes over.
        let mut pending = inner.pending.hold();
        self.logged_held(&mut log, &mut pending)?;
        let seq = inner.seq.load(std::sync::atomic::Ordering::Acquire);
        let mut image_head = lock(&inner.image)?;
        let old = [
            ChainReader::new(&inner.pool, inner.file, *image_head)?.pages()?,
            ChainReader::new(&inner.pool, inner.file, log.0.head)?.pages()?,
        ];
        let mut w = ChainWriter::new(&inner.pool, inner.file)?;
        if let Err(error) = image::write(&graph, (&codec, seq), &mut w) {
            // Unpublished pages, so a failed free leaks pages only.
            let _ = w.abandon();
            return Err(error);
        }
        let (head, mut pages) = w.finish()?;
        let fresh = Tail::create(&inner.pool, inner.file).and_then(|tail| {
            pages.push(tail.head);
            let config = self.config();
            let bytes = meta_bytes(&config, (inner.metric.name(), inner.quantizer.as_ref().map(|q| q.name())), (head, tail.head));
            *inner.pool.write(inner.file, inner.meta)? = bytes;
            Ok(tail)
        });
        let tail = match fresh {
            Ok(tail) => tail,
            Err(error) => {
                // As above, as the meta page still names the old ones.
                let _ = free_pages(&inner.pool, inner.file, &pages);
                return Err(error);
            }
        };
        *image_head = head;
        *log = (tail, 0);
        old.iter().try_for_each(|chain| free_pages(&inner.pool, inner.file, chain))
    }

    /// The graph, read, and its codec's bytes, written by the codec with
    /// no lock held (R-ERR-4). The graph is read again if maintenance
    /// changed the codec meanwhile.
    pub(super) fn codec_bytes(&self) -> Result<(RwLockReadGuard<'_, Graph>, Vec<u8>)> {
        let inner = &*self.inner;
        for _ in 0..TRIES {
            let codec = read(&inner.graph)?.codec().cloned();
            let mut bytes = Vec::new();
            if let Some(codec) = &codec {
                codec.write(&mut bytes);
            }
            let graph = read(&inner.graph)?;
            let same = match (graph.codec(), &codec) {
                (Some(now), Some(then)) => Arc::ptr_eq(now, then),
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            };
            if same {
                return Ok((graph, bytes));
            }
        }
        Err(contended())
    }

    /// The configuration it keeps in its meta page.
    fn config(&self) -> Config {
        let inner = &*self.inner;
        Config {
            dims: inner.dims,
            m: inner.m,
            ef_construction: inner.tuning.ef_construction.load(Relaxed),
            ef_search: inner.tuning.ef_search.load(Relaxed),
            extend: inner.tuning.extend.load(Relaxed),
            keep_pruned: inner.tuning.keep_pruned.load(Relaxed),
            seed: inner.seed,
            train_rows: inner.train_rows,
            rerank: inner.tuning.rerank.load(Relaxed),
        }
    }

    /// Changes the options that change in place. They are efConstruction,
    /// efSearch, extendCandidates, keepPrunedConnections and re-ranking.
    pub fn tune(&self, config: &Config) {
        let t = &self.inner.tuning;
        t.ef_construction.store(config.ef_construction.max(1), Relaxed);
        t.ef_search.store(config.ef_search.max(1), Relaxed);
        t.extend.store(config.extend, Relaxed);
        t.keep_pruned.store(config.keep_pruned, Relaxed);
        t.rerank.store(config.rerank, Relaxed);
    }

    /// Whether it has a quantizer, which a load trains first.
    pub fn has_quantizer(&self) -> bool {
        self.inner.quantizer.is_some()
    }

    /// Adds every entry of `entries` to the index, empty, which nothing
    /// else reads or writes meanwhile. It trains its quantizer first if
    /// there are enough entries, and then writes its image.
    ///
    /// # Errors
    ///
    /// As `insert`, and the entries' own.
    pub fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>) -> Result<()> {
        self.load_on(entries, &Alone)
    }

    /// \[DESIGN\] (RULES.md D1569) As `load`, the quantizer trained in
    /// pieces `spread` runs. On more than one thread the trained graph is
    /// put in place empty and the entries are inserted by pieces of
    /// `LINK_PIECE` beside one another, as inserts beside writers run
    /// (D1567). On one they are linked into a graph built apart.
    ///
    /// # Errors
    ///
    /// As `load`, and the spread's.
    pub fn load_on(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        let inner = &*self.inner;
        let mut flat = Vec::new();
        let mut rows = Vec::new();
        let mut held = inner.budget.reserve(0, "an HNSW index's load")?;
        for entry in entries {
            let (vector, row) = entry?;
            inner.metric.check(&vector, inner.dims)?;
            held.resize(held.bytes().saturating_add(size_of_val(vector.as_slice())))?;
            flat.extend_from_slice(&vector);
            rows.push(row);
        }
        // Built apart, with no lock held as the metric and codec run
        // (R-ERR-4), then put in place of the empty graph.
        let mut graph = Graph::new(inner.dims, (inner.m, inner.m.saturating_mul(2)), None);
        if rows.len() >= inner.train_rows {
            self.train(&mut graph, &flat, spread)?;
        }
        if spread.degree() > 1 {
            self.put(graph)?;
            self.linked((Arc::new(flat), Arc::new(rows)), spread)?;
        } else {
            for (vector, row) in flat.chunks_exact(inner.dims).zip(rows) {
                if let Some(bytes) = inner.insert_owned(&mut graph, (vector, vector_hash(vector), row)) {
                    grow(&mut *lock(&inner.memory)?, bytes)?;
                }
            }
            self.put(graph)?;
        }
        drop(held);
        self.save()
    }

    /// Puts `graph` in place of the empty one, in a new epoch.
    fn put(&self, mut graph: Graph) -> Result<()> {
        let inner = &*self.inner;
        let mut now = write(&inner.graph)?;
        if now.len() > 0 {
            return Err(SqlError::new(Code::Api, "[DESIGN] an HNSW index was written to during its load"));
        }
        graph.epoch = now.epoch.wrapping_add(1);
        graph.set_changes(now.changes().wrapping_add(1));
        now.nodes().retire();
        *now = graph;
        settle(&mut *lock(&inner.memory)?, &now);
        Ok(())
    }

    /// Inserts each vector of `flat` with its row of `rows`, in pieces of
    /// `LINK_PIECE` that `spread` runs beside one another.
    fn linked(&self, (flat, rows): (Arc<Vec<f32>>, Arc<Vec<u64>>), spread: &dyn Spread) -> Result<()> {
        let (me, dims) = (self.clone(), self.inner.dims.max(1));
        let pieces = rows.len().div_ceil(LINK_PIECE);
        let work: Piece = Arc::new(move |piece| {
            let from = piece.saturating_mul(LINK_PIECE);
            let to = from.saturating_add(LINK_PIECE).min(rows.len());
            let vectors = flat.get(from.saturating_mul(dims)..to.saturating_mul(dims)).unwrap_or_default();
            let taken = rows.get(from..to).unwrap_or_default();
            vectors.chunks_exact(dims).zip(taken).try_for_each(|(vector, &row)| me.insert(vector, row))
        });
        spread.each(pieces, work)
    }

    /// Trains the quantizer, if it has one, on a sample of `flat`, its
    /// passes measured by `spread`, and makes every node of `graph` keep
    /// its code, encoded in pieces `spread` runs.
    fn train(&self, graph: &mut Graph, flat: &[f32], spread: &dyn Spread) -> Result<()> {
        let inner = &*self.inner;
        let Some(quantizer) = inner.quantizer.as_ref() else { return Ok(()) };
        if graph.codec().is_some() {
            return Ok(());
        }
        let trained = quantizer.train_spread(&sample(flat, inner.dims, inner.seed), inner.dims, inner.seed, spread)?;
        let mut all = Vec::with_capacity(graph.len().saturating_mul(inner.dims));
        let mut buf = vec![0.0_f32; inner.dims];
        for id in 0..u32::try_from(graph.len()).unwrap_or(NONE) {
            all.extend_from_slice(graph.vector(id, &mut buf));
        }
        // Each node's code its own, so the codes are the same at any degree.
        let (by, bytes) = (Arc::clone(&trained), trained.code_bytes());
        let codes = per_point(spread, (&Arc::new(all), inner.dims), ENCODE_MEASURES, move |v| {
            let mut code = vec![0_u8; bytes];
            by.encode(v, &mut code);
            code
        })?;
        graph.recode(trained, &codes.concat());
        Ok(())
    }

    /// Trains the quantizer on `copy`'s live vectors as `taken` gives them
    /// if it is due, its passes and codes run by `spread`, and gives the
    /// delta of the codebook if it trained (RULES.md D1584).
    fn trained(&self, copy: &mut Graph, taken: fn(&Graph) -> Vec<f32>, spread: &dyn Spread) -> Result<Option<Vec<u8>>> {
        let inner = &*self.inner;
        if inner.quantizer.is_none() || copy.code_bytes().is_some() || copy.live() < inner.train_rows {
            return Ok(None);
        }
        let flat = taken(copy);
        self.train(copy, &flat, spread)?;
        Ok(book_of(copy).map(|book| linked::codec(&book)))
    }

    /// \[DESIGN\] (RULES.md D1565, D1584) Trains the quantizer and recodes
    /// every node as a build beside writers ends, if it keeps no codes yet
    /// and holds HNSW.TRAIN_AT live nodes, the passes and codes run by
    /// `spread`, the fill's workers. It trains on the live vectors in the
    /// order of their rows, whatever order the workers inserted them in, so
    /// a build trains one codebook at any degree. A copy following trains
    /// nothing. Whether it trained. A
    /// change meanwhile lets the work go, and maintenance trains it later.
    /// The codebook's delta is pushed, and the build logs the index whole
    /// after its definition, its codebook with it.
    ///
    /// # Errors
    ///
    /// As `maintain`, and the spread's.
    pub fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        if self.following() {
            return Ok(false);
        }
        let Some((mut copy, changes, held)) = self.copied()? else { return Ok(false) };
        let Some(delta) = self.trained(&mut copy, live_by_row, spread)? else { return Ok(false) };
        let swapped = self.swap(copy, changes, &[delta])?;
        drop(held);
        Ok(swapped)
    }

    /// Whether maintenance is due. It is due for tombstones past a fifth of
    /// the nodes, for a quantizer to train, or for a long log.
    pub fn maintenance_due(&self) -> bool {
        let inner = &*self.inner;
        let Ok(graph) = read(&inner.graph) else { return false };
        let records = lock(&inner.log).map_or(0, |log| log.1);
        let nodes = u64::try_from(graph.len()).unwrap_or(u64::MAX);
        let dead = tombstones_due(&graph);
        let untrained = inner.quantizer.is_some() && graph.code_bytes().is_none() && graph.live() >= inner.train_rows;
        // A copy following repairs and trains nothing of its own.
        let own = (dead || untrained) && !self.following();
        own || records > LOG_LEAST.max(nodes.checked_div(LOG_SHARE).unwrap_or(0))
    }

    /// Does the maintenance due, and whether it did any.
    ///
    /// # Errors
    ///
    /// As `save`, the quantizer's, and a poisoned lock.
    pub fn maintain(&self) -> Result<bool> {
        if !self.maintenance_due() {
            return Ok(false);
        }
        let inner = &*self.inner;
        if self.following() {
            self.save()?;
            return Ok(true);
        }
        // Past `MOST_LOST` swaps lost to writers, they wait for this one.
        let _fenced = if inner.lost.load(Relaxed) >= fence::MOST_LOST { Some(inner.fence.raise()?) } else { None };
        if let Some((mut copy, changes, held)) = self.copied()? {
            // The deltas that make the graph the copy, so each copy of the
            // index makes it so and recomputes nothing (RULES.md D1584).
            let mut deltas: Vec<Vec<u8>> = self.trained(&mut copy, live_vectors, &Alone)?.into_iter().collect();
            let mut repaired = true;
            if tombstones_due(&copy) {
                let mut s = inner.scratch.take();
                copy.repair(&inner.metric, &inner.build(), &mut s);
                inner.scratch.give(s);
                let graph = read(&inner.graph)?;
                repaired = graph.changes() == changes;
                deltas.extend(linked::changed_lists(&graph, &copy));
                drop(graph);
                copy = copy.compacted();
                deltas.push(linked::compact());
            }
            let swapped = deltas.is_empty() || (repaired && self.swap(copy, changes, &deltas)?);
            drop(held);
            if !swapped {
                // Changed meanwhile, so the work is let go. Maintenance
                // stays due for the next try, fenced once it has lost
                // enough.
                inner.lost.fetch_add(1, Relaxed);
                return Ok(false);
            }
            inner.lost.store(0, Relaxed);
        }
        self.save()?;
        Ok(true)
    }

    /// A copy of the graph for maintenance to work on with no lock held
    /// (R-ERR-4), with its count of changes and the copy's reservation of
    /// the budget. Gives none if it needs no repair or training, only a
    /// save.
    fn copied(&self) -> Result<Option<(Graph, u64, Reservation)>> {
        let inner = &*self.inner;
        let graph = read(&inner.graph)?;
        let untrained = inner.quantizer.is_some() && graph.code_bytes().is_none() && graph.live() >= inner.train_rows;
        let dead = tombstones_due(&graph);
        if !(untrained || dead) {
            return Ok(None);
        }
        let used = lock(&inner.memory)?.1;
        let held = inner.budget.reserve(used, "an HNSW index's maintenance copy")?;
        // Taken before the copy, so a change made beside it moves the count
        // on past this one and the copy is let go (RULES.md D1567).
        let changes = graph.changes();
        let copy = graph.clone();
        Ok(Some((copy, changes, held)))
    }

    /// Puts `built` in place of the graph, in a new epoch, if the graph has
    /// had no change since `changes` and no writer is past the fence. Gives
    /// whether it did. A writer past the fence may yet link its node's back
    /// edges, which a renumbered graph would lose.
    fn swap(&self, built: Graph, changes: u64, deltas: &[Vec<u8>]) -> Result<bool> {
        let inner = &*self.inner;
        let mut graph = write(&inner.graph)?;
        if graph.changes() != changes || !inner.fence.idle()? {
            return Ok(false);
        }
        let mut pending = inner.pending.hold();
        for d in deltas {
            pending.push(d);
        }
        drop(pending);
        let mut built = built;
        built.epoch = graph.epoch.wrapping_add(1);
        built.set_changes(changes.wrapping_add(1));
        graph.nodes().retire();
        *graph = built;
        inner.scratch.clear();
        settle(&mut *lock(&inner.memory)?, &graph);
        Ok(true)
    }

    /// Frees every page it holds, for an index dropped, which nothing reads
    /// again.
    ///
    /// # Errors
    ///
    /// The buffer pool's. Some pages may be freed already.
    pub fn free(&self) -> Result<()> {
        let inner = &*self.inner;
        let image: PageId = *lock(&inner.image)?;
        let log = lock(&inner.log)?.0.head;
        for head in [image, log] {
            free_pages(&inner.pool, inner.file, &ChainReader::new(&inner.pool, inner.file, head)?.pages()?)?;
        }
        inner.pool.free(inner.file, inner.meta)
    }
}

/// Reserves what `graph` holds now, as a replay of its deltas leaves it,
/// and counts it as the reservation's use (`settle`).
///
/// # Errors
///
/// SQLCODE -918 if the budget refuses.
pub(super) fn reserve_for(memory: &mut (Reservation, usize), graph: &Graph) -> Result<()> {
    let used: usize = graph.levels().into_iter().map(|level| graph.node_bytes(level)).sum();
    grow(memory, used.saturating_sub(memory.1))?;
    settle(memory, graph);
    Ok(())
}

/// Counts what `graph` holds now as the reservation's use, giving back
/// what it no longer needs past a step.
pub(super) fn settle(memory: &mut (Reservation, usize), graph: &Graph) {
    let used: usize = graph.levels().into_iter().map(|level| graph.node_bytes(level)).sum();
    memory.1 = used;
    let enough = used.saturating_add(MEMORY_STEP);
    if memory.0.bytes() > enough {
        memory.0.resize_anyway(enough);
    }
}

/// The bytes of `graph`'s codec, if it keeps codes, written with no lock
/// held, as the codec may be a plug-in's.
fn book_of(graph: &Graph) -> Option<Vec<u8>> {
    graph.codec().map(|codec| {
        let mut bytes = Vec::new();
        codec.write(&mut bytes);
        bytes
    })
}

/// The live nodes' full vectors, one after another, for training.
fn live_vectors(graph: &Graph) -> Vec<f32> {
    let mut flat = Vec::new();
    let mut buf = vec![0.0_f32; graph.dims];
    for id in (0..u32::try_from(graph.len()).unwrap_or(u32::MAX)).filter(|id| graph.is_live(*id)) {
        flat.extend_from_slice(graph.vector(id, &mut buf));
    }
    flat
}

/// The live nodes' full vectors, one after another, in the order of their
/// rows and then their vectors' hashes, which no numbering of the nodes
/// changes.
fn live_by_row(graph: &Graph) -> Vec<f32> {
    let mut buf = vec![0.0_f32; graph.dims];
    let mut found: Vec<(u64, u64, u32)> = (0..u32::try_from(graph.len()).unwrap_or(u32::MAX))
        .filter(|id| graph.is_live(*id))
        .map(|id| (graph.row(id), vector_hash(graph.vector(id, &mut buf)), id))
        .collect();
    found.sort_unstable();
    let mut flat = Vec::with_capacity(found.len().saturating_mul(graph.dims));
    for (_, _, id) in found {
        flat.extend_from_slice(graph.vector(id, &mut buf));
    }
    flat
}

/// At most `SAMPLE_MOST` of `flat`'s vectors, chosen by `seed`.
pub fn sample(flat: &[f32], dims: usize, seed: u64) -> Vec<f32> {
    let n = flat.len().checked_div(dims).unwrap_or(0);
    if n <= SAMPLE_MOST {
        return flat.to_vec();
    }
    let mut order: Vec<usize> = (0..n).collect();
    let mut rng = Rng::new(seed);
    for at in 0..SAMPLE_MOST {
        let pick = at.saturating_add(rng.below(n.saturating_sub(at)));
        order.swap(at, pick);
    }
    let mut out = Vec::with_capacity(SAMPLE_MOST.saturating_mul(dims));
    for &at in order.iter().take(SAMPLE_MOST) {
        out.extend_from_slice(flat.get(at.saturating_mul(dims)..at.saturating_add(1).saturating_mul(dims)).unwrap_or_default());
    }
    out
}
