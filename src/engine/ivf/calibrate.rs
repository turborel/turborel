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
//! and one. A query's recall at a count of probes is the share of its
//! neighbours found, and the least count whose mean recall, less its
//! margin at 95% confidence, reaches an accuracy is kept for each
//! accuracy from 1 to 100, in the state the log holds, so every copy
//! probes alike. All lists probed find every neighbour of every query, a
//! recall of 1 with no margin, so every accuracy is reached by at most
//! every list. The queries are held out of the sample its k-means and
//! quantizer train on (`training_sample`), so its centroids were not
//! drawn toward them, and they stand for queries it never saw. The scan of the lists runs a list a piece on the
//! threads of a `Spread`.

use std::cmp::Ordering;
use std::sync::Arc;

use super::lists;
use super::write::floats_of;
use super::{Inner, Ivf, State};
use crate::disk::pager::PageId;
use crate::engine::hnsw::random::{Rng, vector_hash};
use crate::engine::hnsw::{Codec, Metric, SAMPLE_MOST};
use crate::engine::spread::{Spread, gather};
use crate::error::Result;
use crate::hash::xxhash::xxh3_64_words;
use crate::sync::read;

/// \[DESIGN\] The true nearest rows of each query a recall counts, the
/// recall at 10 the accuracy report measures (RULES.md D1580).
pub(super) const NEAREST: usize = 10;

/// \[DESIGN\] The entries taken as queries. Were each query's `NEAREST`
/// neighbours independent trials of whether a count of probes finds
/// them, a recall near 0.9 known within 0.02 either way at 95% confidence
/// would ask n ≥ 1.96² × 0.9 × 0.1 / 0.02² = 865 trials by the binomial
/// bound, and 87 queries of ten are the least that give as many. The
/// neighbours of one query are not independent, as they lie in the same
/// few lists, so 87 is the least sample that could give that margin, and
/// the margin kept is measured of the queries' own recalls (`Z`).
pub(super) const QUERIES: usize = 87;

/// \[DESIGN\] The normal quantile of 97.5%. A count of probes is kept
/// for an accuracy when the mean recall of the queries, less `Z` times
/// its standard error, reaches it. Each query's recall is one trial, so
/// the neighbours' correlation widens the margin as it widens the
/// recalls' spread. The two-sided interval at 95% falls short on one side
/// 2.5% of the time, so the true recall misses the accuracy no more often
/// than that.
pub(super) const Z: f64 = 1.96;

/// A share's slack for the rounding of the sums of recalls.
const SLACK: f64 = 1e-9;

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
        let mut needs = Vec::with_capacity(QUERIES);
        for (query, best) in self.neighbours(state, spread)? {
            let ranks = ranks(&inner.metric, (&shape.centroids, inner.dims), &query.vector);
            needs.push(best.iter().map(|(_, _, list)| ranks.get(*list).map_or(lists, |r| r.saturating_add(1))).collect());
        }
        Ok(table(&needs, lists))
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
                let key = query_key(inner.seed, row, hash);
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
    /// measured them, counting the entries deleted since (`thinned`), or
    /// none untrained.
    pub fn probes_for(&self, accuracy: u8) -> Option<usize> {
        self.inner.probes_for(accuracy)
    }
}

impl Inner {
    /// As `Ivf::probes_for`, for a search that finds its own count.
    pub(super) fn probes_for(&self, accuracy: u8) -> Option<usize> {
        let state = read(&self.state).ok()?;
        let lists = state.shape.heads.len().max(1);
        measured(&state.shape.probes, accuracy).map(|probes| thinned(probes, (state.live, state.dead)).min(lists))
    }
}

/// The least probes of the table `probes` that meet `accuracy`, a
/// percentage, or none of a table not measured.
fn measured(probes: &[u32], accuracy: u8) -> Option<usize> {
    let at = usize::from(accuracy).clamp(1, ACCURACIES).saturating_sub(1);
    probes.get(at).and_then(|p| usize::try_from(*p).ok())
}

/// \[DESIGN\] (RULES.md D3930) The probes measured as `probes` once the
/// lists hold `dead` entries deleted beside `live` ones. The table was
/// measured on lists of live entries alone, as training writes them, and
/// a deleted entry stays in its list until maintenance writes the lists
/// anew past a share of them (R10.10). A list then gives `live` of every
/// `live + dead` entries it held, so a search reads as many live entries
/// as the measured probes read by probing that many more lists, rounded
/// up. A list of no live entry is probed as measured.
pub(super) fn thinned(probes: usize, (live, dead): (u64, u64)) -> usize {
    let Ok(measured) = u64::try_from(probes) else { return probes };
    let total = measured.saturating_mul(live.saturating_add(dead)).saturating_add(live.saturating_sub(1));
    total.checked_div(live).and_then(|p| usize::try_from(p).ok()).unwrap_or(probes)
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

/// For each accuracy from 1 to 100, the least probes, of `lists`, whose
/// queries' mean recall less `Z` standard errors reaches it, each query's
/// neighbours needing the probes `needs` holds for it. A neighbour found
/// by `p` probes is found by more. None of no neighbours.
pub(super) fn table(needs: &[Vec<usize>], lists: usize) -> Vec<u32> {
    let asked: Vec<&[usize]> = needs.iter().map(Vec::as_slice).filter(|n| !n.is_empty()).collect();
    if asked.is_empty() {
        return Vec::new();
    }
    let most = lists.max(1);
    // The least recall each count of probes is known to reach, up to the
    // first that finds every neighbour.
    let mut known = Vec::new();
    for probes in 1..=most {
        let least = least_recall(&asked, probes);
        known.push(least);
        if least >= 1.0_f64 {
            break;
        }
    }
    (1..=ACCURACIES)
        .map(|accuracy| {
            let goal = share(accuracy, ACCURACIES);
            let probes = known.iter().position(|least| least + SLACK >= goal).map_or(most, |at| at.saturating_add(1));
            u32::try_from(probes).unwrap_or(u32::MAX)
        })
        .collect()
}

/// The mean recall of the queries `asked` at `probes`, less `Z` standard
/// errors, each query's recall the share of its neighbours that need no
/// more probes. Of one query, whose spread is unknown, its recall.
fn least_recall(asked: &[&[usize]], probes: usize) -> f64 {
    let recalls: Vec<f64> = asked.iter().map(|n| share(n.iter().filter(|p| **p <= probes).count(), n.len())).collect();
    let count = share(recalls.len(), 1);
    let mean = recalls.iter().sum::<f64>() / count;
    if recalls.len() < 2 {
        return mean;
    }
    let spread = recalls.iter().map(|r| (r - mean) * (r - mean)).sum::<f64>() / (count - 1.0_f64);
    mean - Z * (spread / count).sqrt()
}

/// The key that orders the entries of `row` and vector hash `hash` as
/// queries, of an index of `seed`.
pub(super) fn query_key(seed: u64, row: u64, hash: u64) -> u64 {
    xxh3_64_words(&[row, hash], seed)
}

/// Keeps `key` among `least`, the `QUERIES` least distinct keys met, in
/// order.
pub(super) fn least_keys(least: &mut Vec<u64>, key: u64) {
    if least.len() >= QUERIES && least.last().is_some_and(|last| key >= *last) {
        return;
    }
    if let Err(at) = least.binary_search(&key) {
        least.insert(at, key);
        least.truncate(QUERIES);
    }
}

/// The vectors of `flat`, `dims` each and of rows `rows`, an index of
/// `seed` trains on, all but the queries it will measure its probes by,
/// at most `SAMPLE_MOST` of them picked as `sample` picks.
pub(super) fn training_sample(flat: &[f32], rows: &[u64], (dims, seed): (usize, u64)) -> Vec<f32> {
    let vectors: Vec<&[f32]> = flat.chunks_exact(dims.max(1)).collect();
    let keys: Vec<u64> = rows.iter().zip(&vectors).map(|(row, v)| query_key(seed, *row, vector_hash(v))).collect();
    let mut held = Vec::with_capacity(QUERIES.saturating_add(1));
    for key in &keys {
        least_keys(&mut held, *key);
    }
    let mut order: Vec<usize> = (0..keys.len()).filter(|at| keys.get(*at).is_some_and(|k| held.binary_search(k).is_err())).collect();
    let picked = order.len().min(SAMPLE_MOST);
    if order.len() > SAMPLE_MOST {
        let mut rng = Rng::new(seed);
        for at in 0..SAMPLE_MOST {
            let pick = at.saturating_add(rng.below(order.len().saturating_sub(at)));
            order.swap(at, pick);
        }
    }
    let mut out = Vec::with_capacity(picked.saturating_mul(dims));
    for at in order.iter().take(picked) {
        out.extend_from_slice(vectors.get(*at).copied().unwrap_or_default());
    }
    out
}

/// `part` of `whole` as a share, 0 of none.
fn share(part: usize, whole: usize) -> f64 {
    let float = |n: usize| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
    if whole == 0 { 0.0_f64 } else { float(part) / float(whole) }
}
