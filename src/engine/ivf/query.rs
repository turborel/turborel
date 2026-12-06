//! \[DESIGN\] IVF search. The centroids are measured, and then the NPROBE
//! nearest lists are scanned a page at a time. A bounded heap keeps the k
//! nearest live entries the filter takes. Past the NPROBE lists, the next
//! nearest are scanned too, until the filter has taken as many entries as
//! those lists held, and k. So a selective filter widens the search in
//! step with its selectivity, rather than giving fewer or worse rows
//! (vector_standard R9.3). A query may set its own probes, the
//! document's NEIGHBOR PARTITION PROBES (§9.2). A quantized index measures
//! codes and gives RERANK_FACTOR times k candidates, re-scored exactly by
//! the caller's `exact` (R7.1). It scores each code by its codec's measure
//! of codes from the query, prepared once a search, where the codec has
//! one, and a range search only by one in the metric's units. Otherwise it
//! decodes each code into the search's buffer (RULES.md D2790).

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use super::write::floats_of;
use super::{Inner, Ivf, Shape, Wanted, lists};
use crate::disk::pager::PageId;
use crate::engine::hnsw::{Codec, Filter, Gauge, RERANK_FACTOR, Search, finish};
use crate::error::Result;
use crate::sync::lock_builtin;

/// \[DESIGN\] (RULES.md D3930) An automatic NPROBE of a range search
/// scans one list in eight. The probes an index measures as it trains
/// (`calibrate.rs`) are those that find the ten nearest rows, and a radius
/// may hold many more, lying in more lists, so the table answers for no
/// range. The share is a choice no measurement of the index makes.
pub(crate) const AUTO_PROBE_SHARE: usize = 8;
/// \[DESIGN\] (RULES.md D3930) The accuracy an automatic NPROBE of a
/// search of the nearest rows meets, the default TARGET_ACCURACY. It
/// probes the least lists the index measured to find nine in ten of the
/// ten nearest as it trained, counting the entries deleted since, which
/// is what that accuracy asks of it, and every list if it measured none,
/// as a search of an accuracy does (`index/vector/ask.rs`).
pub(crate) const AUTO_ACCURACY: u8 = crate::index::vector::DEFAULT_ACCURACY;
/// \[DESIGN\] The buffer sets kept for searches, one a thread searching.
const POOLED: usize = 64;

/// A row and its distance, ordered by distance, then row (R9.5).
#[derive(Debug, Clone, Copy)]
pub(super) struct Near {
    pub(super) distance: f32,
    pub(super) row: u64,
    /// The squared norm of its decoded vector.
    pub(super) norm: f32,
    /// Where a search that measures its pool again on decoded vectors
    /// (D2790) keeps its code, in codes of `Buffers::codes`.
    pub(super) slot: usize,
}

impl Ord for Near {
    fn cmp(&self, o: &Self) -> Ordering {
        self.distance.total_cmp(&o.distance).then(self.row.cmp(&o.row))
    }
}

impl PartialOrd for Near {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl PartialEq for Near {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}

impl Eq for Near {}

/// One search's reusable buffers.
#[derive(Default)]
pub struct Buffers {
    page: Vec<u8>,
    pub(super) vector: Vec<f32>,
    pub(super) order: Vec<(f32, usize)>,
    heap: BinaryHeap<Near>,
    /// The codes of a pool measured again on decoded vectors, by slot.
    pub(super) codes: Vec<u8>,
}

impl Inner {
    /// A buffer set, kept or new.
    pub(super) fn buffers(&self) -> Buffers {
        lock_builtin(&self.buffers).pop().unwrap_or_default()
    }

    /// Gives `buffers` back.
    pub(super) fn give(&self, buffers: Buffers) {
        let mut kept = lock_builtin(&self.buffers);
        if kept.len() < POOLED {
            kept.push(buffers);
        }
    }

    /// The lists a search for `wanted` scans of `lists`. It is the
    /// search's own count, else the index's, else `automatic`, and at
    /// least one and at most all.
    pub(super) fn probes(&self, asked: Option<usize>, lists: usize, wanted: Wanted) -> usize {
        let set = asked.unwrap_or_else(|| self.tuning.probes.load(Relaxed));
        let probes = if set == 0 { self.automatic(lists, wanted) } else { set };
        probes.clamp(1, lists.max(1))
    }

    /// The lists of `lists` a search for `wanted` scans of an index of no
    /// NPROBE (RULES.md D3930). Of the nearest rows, those measured for
    /// `AUTO_ACCURACY`, else every list. Within a radius, one in
    /// `AUTO_PROBE_SHARE`.
    pub(super) fn automatic(&self, lists: usize, wanted: Wanted) -> usize {
        match wanted {
            Wanted::Nearest(_) => self.probes_for(AUTO_ACCURACY).unwrap_or(lists),
            Wanted::Within(_) => lists.div_ceil(AUTO_PROBE_SHARE),
        }
    }

    /// Orders `state`'s lists by their centroids' distance from `q`.
    pub(super) fn order(&self, state: &Shape, q: &[f32], order: &mut Vec<(f32, usize)>) {
        order.clear();
        if state.centroids.is_empty() {
            order.push((0.0, 0));
            return;
        }
        order.extend(state.centroids.chunks_exact(self.dims).enumerate().map(|(at, c)| (self.metric.distance(q, c), at)));
        order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    }

    /// Scans list `at` of `state`, giving `sink` each live entry's
    /// distance from the query of `gauge`, row and norm, and its stored
    /// code or vector, of the rows `filter` takes; the live entries it
    /// held, and those taken.
    pub(super) fn scan(
        &self,
        state: &Shape,
        (gauge, at): (Gauge<'_>, usize),
        b: &mut Buffers,
        (filter, sink): (&mut Option<Filter<'_>>, &mut impl FnMut(Near, &[u8])),
    ) -> Result<(u64, u64)> {
        let Buffers { page, vector, .. } = b;
        vector.resize(self.dims, 0.0);
        let (mut held, mut taken) = (0_u64, 0_u64);
        let mut next = state.heads.get(at).copied();
        while let Some(id) = next {
            next = lists::read_page(&self.pool, self.file, id, page)?;
            for e in page.chunks_exact(state.layout.width) {
                let Some((row, _, _)) = lists::fields(e).filter(|f| f.1 > 0) else { continue };
                held = held.saturating_add(1);
                if !filter.as_mut().is_none_or(|f| f(row)) {
                    continue;
                }
                taken = taken.saturating_add(1);
                let (stored, norm) = (e.get(lists::ENTRY_HEAD..).unwrap_or_default(), lists::norm(e));
                let distance = match (&state.codec, gauge.codes) {
                    (Some(_), Some(codes)) => codes.distance(stored, norm),
                    (Some(codec), None) => {
                        codec.decode(stored, vector);
                        gauge.metric.between(gauge.probe, (vector, norm))
                    }
                    (None, _) => {
                        floats_of(stored, vector);
                        gauge.metric.between(gauge.probe, (vector, norm))
                    }
                };
                sink(Near { distance, row, norm, slot: 0 }, stored);
            }
        }
        Ok((held, taken))
    }
}

impl Ivf {
    /// The `k` nearest rows to `q` that `search.filter` takes, scanning
    /// `search.probes` lists, or the index's NPROBE, and more while fewer
    /// than k are found.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a vector of the wrong length or a metric giving
    /// no finite distance; the buffer pool's; a poisoned lock.
    pub fn nearest(&self, q: &[f32], k: usize, search: Search<'_>) -> Result<Vec<(f32, u64)>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let Search { probes, mut filter, exact, .. } = search;
        // The shape is taken under the lock, and its lists read after
        // (R-ERR-4), so the filter, codec and metric run with no lock held.
        let state = self.snapshot()?;
        let probes = inner.probes(probes, state.heads.len(), Wanted::Nearest(k));
        let mut b = inner.buffers();
        inner.order(&state, q, &mut b.order);
        let mut heap = std::mem::take(&mut b.heap);
        heap.clear();
        let mut codes = std::mem::take(&mut b.codes);
        let order = std::mem::take(&mut b.order);
        let mut scanned = Ok(());
        // The entries the first `probes` lists held, and those the filter
        // has taken. Past those lists, scanning goes on until it has taken
        // as many as an unfiltered search measures.
        let (mut quota, mut taken) = (0_u64, 0_u64);
        let scorer = state.codec.as_deref().and_then(|c| c.scorer(q, &inner.metric));
        let gauge = Gauge::of(&inner.metric, inner.metric.probe(q), (scorer.as_ref(), false));
        let (pool, rerank) = (k.saturating_mul(RERANK_FACTOR).saturating_mul(gauge.widening()), inner.tuning.rerank.load(Relaxed));
        let again = state.codec.is_some() && gauge.decodes_pool(rerank);
        let wanted = if state.codec.is_some() && (rerank || again) { pool } else { k };
        let width = state.codec.as_deref().map_or(0, Codec::code_bytes);
        codes.clear();
        codes.resize(if again { wanted.saturating_mul(width) } else { 0 }, 0);
        for (n, (_, at)) in order.iter().enumerate() {
            if n >= probes && heap.len() >= wanted && taken >= quota {
                break;
            }
            match inner.scan(
                &state,
                (gauge, *at),
                &mut b,
                (&mut filter, &mut |near, code| keep(&mut heap, near, (wanted, again.then_some((codes.as_mut_slice(), code, width))))),
            ) {
                Ok((held, took)) => {
                    quota = if n < probes { quota.saturating_add(held) } else { quota };
                    taken = taken.saturating_add(took);
                }
                Err(error) => {
                    scanned = Err(error);
                    break;
                }
            }
        }
        let mut found = pooled(&mut heap, (state.codec.as_deref().filter(|_| again), gauge), (&codes, width), &mut b.vector);
        drop(scorer);
        drop(state);
        (b.heap, b.order, b.codes) = (heap, order, codes);
        inner.give(b);
        scanned?;
        let kept = if exact.is_some() || again { k } else { wanted };
        finish(&mut found, exact, kept);
        Ok(found)
    }

    /// Every row within `radius` of `q` that `search.filter` takes, of the
    /// NPROBE nearest lists. It is approximate, as any search of it is
    /// (R9.1).
    ///
    /// # Errors
    ///
    /// As `nearest`.
    pub fn range(&self, q: &[f32], radius: f32, search: Search<'_>) -> Result<Vec<(f32, u64)>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let Search { probes, mut filter, exact, .. } = search;
        let state = self.snapshot()?;
        let probes = inner.probes(probes, state.heads.len(), Wanted::Within(radius));
        let mut b = inner.buffers();
        inner.order(&state, q, &mut b.order);
        let order = std::mem::take(&mut b.order);
        let mut found = Vec::new();
        let mut scanned = Ok(());
        let scorer = state.codec.as_deref().and_then(|c| c.scorer(q, &inner.metric));
        let gauge = Gauge::of(&inner.metric, inner.metric.probe(q), (scorer.as_ref(), true));
        for (_, at) in order.iter().take(probes) {
            scanned = inner
                .scan(
                    &state,
                    (gauge, *at),
                    &mut b,
                    (&mut filter, &mut |near, _| found.extend((near.distance <= radius).then_some((near.distance, near.row)))),
                )
                .map(|_| ());
            if scanned.is_err() {
                break;
            }
        }
        drop(scorer);
        drop(state);
        b.order = order;
        inner.give(b);
        scanned?;
        let rescored = exact.is_some();
        finish(&mut found, exact, usize::MAX);
        if rescored {
            found.retain(|(d, _)| *d <= radius);
        }
        Ok(found)
    }
}

/// The (distance, row) of each of `heap`'s entries, which it empties.
/// Given a codec, a search not re-ranked whose pool is measured again on
/// decoded vectors (D2790), each entry's code in `kept` is decoded
/// into `vector` and measured by `gauge`, so the rows asked are the pool's
/// nearest decoded, as a search decoding every code found them. Only the
/// pool's codes are decoded, once the scan is done.
fn pooled(
    heap: &mut BinaryHeap<Near>,
    (codec, gauge): (Option<&dyn Codec>, Gauge<'_>),
    (kept, width): (&[u8], usize),
    vector: &mut Vec<f32>,
) -> Vec<(f32, u64)> {
    let Some(codec) = codec else { return heap.drain().map(|n| (n.distance, n.row)).collect() };
    vector.resize(gauge.probe.0.len(), 0.0);
    heap.drain().map(|n| (settled(&n, (codec, gauge), (kept, width), vector), n.row)).collect()
}

/// The distance by `gauge` of the vector `codec` decodes into `vector` of
/// the code `near` keeps in `kept`, of codes of `width` bytes (D2790).
pub(super) fn settled(near: &Near, (codec, gauge): (&dyn Codec, Gauge<'_>), (kept, width): (&[u8], usize), vector: &mut [f32]) -> f32 {
    let at = near.slot.saturating_mul(width);
    codec.decode(kept.get(at..at.saturating_add(width)).unwrap_or_default(), vector);
    gauge.metric.between(gauge.probe, (&*vector, near.norm))
}

/// Codes kept by slot, of `width` bytes each, with the code of the entry
/// at hand: (codes, code, width).
pub(super) type Slots<'a> = Option<(&'a mut [u8], &'a [u8], usize)>;

/// Keeps `near` among the `k` nearest of `heap`. Given `codes`, of codes
/// of `width` bytes, its code goes in the slot of the entry it displaces,
/// or the next slot free.
pub(super) fn keep(heap: &mut BinaryHeap<Near>, mut near: Near, (k, codes): (usize, Slots<'_>)) {
    let full = heap.len() >= k;
    if full && heap.peek().is_none_or(|far| near >= *far) {
        return;
    }
    near.slot = if full { heap.pop().map_or(0, |far| far.slot) } else { heap.len() };
    if let Some((codes, code, width)) = codes {
        let at = near.slot.saturating_mul(width);
        let (slot, kept) = (codes.get_mut(at..at.saturating_add(width)), code.get(..width));
        if let (Some(slot), Some(kept)) = (slot, kept) {
            slot.copy_from_slice(kept);
        }
    }
    heap.push(near);
}

impl Ivf {
    /// The row of every live entry, once an entry, read a page at a time
    /// as the iterator is consumed. It holds the shape it began in, never
    /// the state's lock, so training meanwhile frees none of the pages it
    /// reads; it gives the entries of that shape, with appends to its
    /// lists made meanwhile, as far as it has not read past them. A
    /// failure, a poisoned lock or the buffer pool's, is its last item.
    pub fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
        match self.snapshot() {
            Ok(shape) => {
                let next = shape.heads.first().copied();
                Box::new(Entries { inner: Arc::clone(&self.inner), shape, list: 0, next, page: Vec::new(), at: 0, done: false })
            }
            Err(error) => Box::new(std::iter::once(Err(error))),
        }
    }
}

/// An iterator of the live entries' rows of one shape.
struct Entries {
    inner: Arc<Inner>,
    shape: Arc<Shape>,
    /// The list being read.
    list: usize,
    /// The page to read next, if any in this list.
    next: Option<PageId>,
    /// The entries of the page read.
    page: Vec<u8>,
    /// The next entry of the page read.
    at: usize,
    /// Whether it has ended, or failed.
    done: bool,
}

impl Entries {
    /// The next live entry's row in the page read, if any.
    fn in_page(&mut self) -> Option<u64> {
        let width = self.shape.layout.width;
        while let Some(e) = self.page.chunks_exact(width).nth(self.at) {
            self.at = self.at.saturating_add(1);
            if let Some((row, count, _)) = lists::fields(e)
                && count > 0
            {
                return Some(row);
            }
        }
        None
    }
}

impl Iterator for Entries {
    type Item = Result<u64>;

    fn next(&mut self) -> Option<Result<u64>> {
        while !self.done {
            if let Some(row) = self.in_page() {
                return Some(Ok(row));
            }
            let Some(page) = self.next else {
                self.list = self.list.saturating_add(1);
                self.next = self.shape.heads.get(self.list).copied();
                self.done = self.next.is_none();
                continue;
            };
            self.at = 0;
            match lists::read_page(&self.inner.pool, self.inner.file, page, &mut self.page) {
                Ok(next) => self.next = next,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            }
        }
        None
    }
}
