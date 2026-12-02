//! \[DESIGN\] The lists an IVF index probes to meet each target accuracy,
//! measured each time it trains (RULES.md D1580). A share of the lists
//! fixed ahead meets a target on some data and misses it on other, so the
//! index measures its own. Once its lists are written, it takes `QUERIES`
//! of its live entries as queries, those of the least XXH3 of their row
//! and vector hash, which no order of its entries changes. It finds each
//! query's `NEAREST` true nearest rows among the other entries, never the
//! query's own, and ranks the lists by their centroids' distance from the
//! query, as a search orders the lists it probes. A true neighbour is
//! found by a search that probes as many lists as its own list's rank
//! and one. The least count of probes whose share of every query's
//! neighbours found reaches an accuracy and the measure's margin is kept
//! for each accuracy from 1 to 100, in the state the log holds, so every copy probes alike. All
//! lists probed find every neighbour, so every accuracy is reached by at
//! most every list. The scan of the lists runs a list a piece on the
//! threads of a `Spread`.

use std::cmp::Ordering;
use std::sync::Arc;

use super::lists;
use super::write::floats_of;
use super::{Ivf, State};
use crate::disk::pager::PageId;
use crate::engine::hnsw::{Codec, Metric};
use crate::engine::spread::{Spread, gather};
use crate::error::Result;
use crate::hash::xxhash::xxh3_64_words;
use crate::sync::read;

/// \[DESIGN\] The true nearest rows of each query a recall counts, the
/// recall at 10 the accuracy report measures (RULES.md D1580).
pub(super) const NEAREST: usize = 10;

/// \[DESIGN\] The entries taken as queries. Each query's `NEAREST`
/// neighbours are each a trial of whether a count of probes finds it, so
/// 87 queries are 870 trials. A recall near 0.9 known within 0.02 either
/// way at 95% confidence asks n ≥ 1.96² × 0.9 × 0.1 / 0.02² = 865 trials
/// by the binomial bound, and 87 is the least count of queries that gives
/// as many.
pub(super) const QUERIES: usize = 87;

/// \[DESIGN\] The points of recall a measure of `QUERIES` may err by
/// either way at 95% confidence, the 0.02 they are derived from. The
/// probes kept for an accuracy find this much more than it of the
/// neighbours, at most all, so the true recall falls short of the
/// accuracy only as rarely as the measure errs past its margin.
pub(super) const MARGIN: usize = 2;

/// The accuracies a table holds, 1 to 100 percent.
pub(super) const ACCURACIES: usize = 100;

/// A query, its entry's row and vector hash, and its vector.
#[derive(Clone)]
pub(super) struct Query {
    pub(super) row: u64,
    pub(super) hash: u64,
    pub(super) vector: Vec<f32>,
}

/// A neighbour found, its distance, its row and its list.
pub(super) type Found = (f32, u64, usize);

/// What a scan of one list needs, shared with the threads that run it.
struct Scan {
    me: Ivf,
    heads: Vec<PageId>,
    width: usize,
    codec: Option<Arc<dyn Codec>>,
    queries: Vec<Query>,
}

impl Ivf {
    /// The least probes of `state`, its lists written, that meet each
    /// accuracy from 1 to 100, its lists scanned on `spread`'s threads.
    /// None for an untrained state, whose one list every search scans.
    ///
    /// # Errors
    ///
    /// The buffer pool's, and the spread's.
    pub(super) fn calibrated(&self, state: &State, spread: &dyn Spread) -> Result<Vec<u32>> {
        let inner = &*self.inner;
        let shape = &*state.shape;
        if shape.centroids.is_empty() {
            return Ok(Vec::new());
        }
        let lists = shape.heads.len();
        let mut needs = Vec::with_capacity(QUERIES.saturating_mul(NEAREST));
        for (query, best) in self.neighbours(state, spread)? {
            let ranks = ranks(&inner.metric, (&shape.centroids, inner.dims), &query.vector);
            needs.extend(best.iter().map(|(_, _, list)| ranks.get(*list).map_or(lists, |r| r.saturating_add(1))));
        }
        Ok(table(&mut needs, lists))
    }

    /// Each query of `state`'s lists and its `NEAREST` nearest live
    /// entries but its own, by distance and then row, its lists scanned on
    /// `spread`'s threads.
    ///
    /// # Errors
    ///
    /// The buffer pool's, and the spread's.
    pub(super) fn neighbours(&self, state: &State, spread: &dyn Spread) -> Result<Vec<(Query, Vec<Found>)>> {
        let shape = &*state.shape;
        let (heads, width, codec) = (shape.heads.clone(), shape.layout.width, shape.codec.clone());
        let queries = self.queries((&heads, width), codec.as_ref())?;
        let lists = heads.len();
        let scan = Arc::new(Scan { me: self.clone(), heads, width, codec, queries });
        let work = Arc::clone(&scan);
        let found = gather(spread, lists, move |list| work.scanned(list))?;
        let mut out = Vec::with_capacity(scan.queries.len());
        for (at, query) in scan.queries.iter().enumerate() {
            let mut best = Vec::with_capacity(NEAREST.saturating_add(1));
            for each in found.iter().filter_map(|piece| piece.get(at)) {
                for f in each {
                    kept(&mut best, *f);
                }
            }
            out.push((query.clone(), best));
        }
        Ok(out)
    }

    /// The `QUERIES` live entries of the least XXH3 of their row and
    /// vector hash, of the lists that begin at `heads`, `width` bytes an
    /// entry, coded by `codec`.
    fn queries(&self, (heads, width): (&[PageId], usize), codec: Option<&Arc<dyn Codec>>) -> Result<Vec<Query>> {
        let inner = &*self.inner;
        let mut kept: Vec<(u64, Query)> = Vec::with_capacity(QUERIES.saturating_add(1));
        let (mut buf, mut v) = (Vec::new(), vec![0.0_f32; inner.dims]);
        for head in heads {
            lists::walk(&inner.pool, inner.file, (*head, width), &mut buf, &mut |_, _, e| {
                let Some((row, _, hash)) = lists::fields(e).filter(|f| f.1 > 0) else { return Ok(()) };
                let key = xxh3_64_words(&[row, hash], inner.seed);
                if kept.len() >= QUERIES && kept.last().is_some_and(|(last, _)| key >= *last) {
                    return Ok(());
                }
                stored(codec, e.get(lists::ENTRY_HEAD..).unwrap_or_default(), &mut v);
                let at = kept.partition_point(|(k, _)| *k < key);
                kept.insert(at, (key, Query { row, hash, vector: v.clone() }));
                kept.truncate(QUERIES);
                Ok(())
            })?;
        }
        Ok(kept.into_iter().map(|(_, query)| query).collect())
    }

    /// The least probes that meet `accuracy`, a percentage, as it last
    /// measured them, or none untrained.
    pub fn probes_for(&self, accuracy: u8) -> Option<usize> {
        let state = read(&self.inner.state).ok()?;
        let at = usize::from(accuracy.clamp(1, 100)).saturating_sub(1);
        state.shape.probes.get(at).and_then(|p| usize::try_from(*p).ok())
    }
}

impl Scan {
    /// Of list `list`, each query's `NEAREST` nearest live entries but its
    /// own, by distance and then row, a row once.
    fn scanned(&self, list: usize) -> Result<Vec<Vec<Found>>> {
        let inner = &*self.me.inner;
        let mut best: Vec<Vec<Found>> = self.queries.iter().map(|_| Vec::new()).collect();
        let Some(head) = self.heads.get(list) else { return Ok(best) };
        let (mut buf, mut v) = (Vec::new(), vec![0.0_f32; inner.dims]);
        lists::walk(&inner.pool, inner.file, (*head, self.width), &mut buf, &mut |_, _, e| {
            let Some((row, _, hash)) = lists::fields(e).filter(|f| f.1 > 0) else { return Ok(()) };
            stored(self.codec.as_ref(), e.get(lists::ENTRY_HEAD..).unwrap_or_default(), &mut v);
            for (query, kept_of) in self.queries.iter().zip(best.iter_mut()) {
                // The query's own entry is no neighbour of it.
                if (row, hash) != (query.row, query.hash) {
                    kept(kept_of, (inner.metric.distance(&query.vector, &v), row, list));
                }
            }
            Ok(())
        })?;
        Ok(best)
    }
}

/// The vector an entry's stored `bytes` stand for, coded by `codec` or
/// none, into `out`.
fn stored(codec: Option<&Arc<dyn Codec>>, bytes: &[u8], out: &mut [f32]) {
    match codec {
        Some(codec) => codec.decode(bytes, out),
        None => floats_of(bytes, out),
    }
}

/// Keeps `found` among `best`, the `NEAREST` nearest by distance and then
/// row, a row once at its nearest.
fn kept(best: &mut Vec<Found>, found: Found) {
    let order = |a: &Found, b: &Found| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
    // Full, a neighbour no nearer than the farthest kept is not kept, and
    // its row, if kept, is kept nearer.
    if best.len() >= NEAREST && best.last().is_some_and(|last| order(&found, last) != Ordering::Less) {
        return;
    }
    if let Some(held) = best.iter_mut().find(|held| held.1 == found.1) {
        if order(&found, held) == Ordering::Less {
            *held = found;
        }
    } else {
        best.push(found);
    }
    best.sort_by(order);
    best.truncate(NEAREST);
}

/// The rank of each list of `centroids`, `dims` each, by its centroid's
/// distance from `query` and then its number, nearest 0.
fn ranks(metric: &Metric, (centroids, dims): (&[f32], usize), query: &[f32]) -> Vec<usize> {
    let mut order: Vec<(f32, usize)> = centroids.chunks_exact(dims.max(1)).map(|c| metric.distance(query, c)).zip(0..).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut ranks = vec![0_usize; order.len()];
    for (rank, (_, list)) in order.into_iter().enumerate() {
        if let Some(slot) = ranks.get_mut(list) {
            *slot = rank;
        }
    }
    ranks
}

/// For each accuracy from 1 to 100, the least probes, of `lists`, that
/// find that share of the neighbours, each of which `needs` the probes it
/// holds. A neighbour found by `p` probes is found by more. None of no
/// neighbours.
pub(super) fn table(needs: &mut [usize], lists: usize) -> Vec<u32> {
    needs.sort_unstable();
    let trials = needs.len();
    if trials == 0 {
        return Vec::new();
    }
    (1..=ACCURACIES)
        .map(|accuracy| {
            // The least count found, of trials, that reaches the accuracy.
            // The share asked is the accuracy and the measure's margin, so
            // the recall it measured is short of the accuracy only past
            // the margin's 95% confidence.
            let share = accuracy.saturating_add(MARGIN).min(ACCURACIES);
            let enough = share.saturating_mul(trials).div_ceil(ACCURACIES).max(1);
            let probes = needs.get(enough.saturating_sub(1)).copied().unwrap_or(lists).clamp(1, lists.max(1));
            u32::try_from(probes).unwrap_or(u32::MAX)
        })
        .collect()
}
