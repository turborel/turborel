//! \[DESIGN\] (RULES.md D1580) An IVF search cut into parts, each part a
//! run of the lists the search probes, searched apart. The lists probed are
//! the NPROBE whose centroids are nearest the query, in order of distance
//! and then of list number (`Inner::order`). A cut is where its part ends
//! in that order, the number of the part's last list, and the fingerprint
//! of the copy that cut, each a u64 big-endian, so the cuts ascend as the
//! parts do. Copies of one fingerprint hold the same centroids, so they
//! order the lists alike, and the log puts each row in the same list of
//! every copy (`logged.rs`). A copy whose fingerprint is not the cut's, as
//! one the log has not yet brought what its primary trained, declines the
//! part. So a member of a replica group searching a part another cut
//! searches the same lists, and finds the same rows (RULES.md D1584).
//!
//! Each part ranks its rows by distance and then by row, as the serial
//! search does, and never widens. A search of the k nearest widens past
//! its lists while a filter refuses an entry of them, or they hold fewer
//! than k (`query.rs`). A part whose filter refused an entry of its lists
//! declines, and the whole search is made serially. Parts holding fewer
//! than k together are found so as they are merged, and the search is made
//! serially then too. A quantized index whose candidates are re-ranked is
//! not cut for the k nearest, since what a part re-ranks of its own lists
//! is not what the serial search re-ranks of them all. A search within a
//! radius scans its lists and no more, so its parts are cut whatever the
//! filter refuses.

use std::collections::BinaryHeap;
use std::sync::atomic::Ordering::Relaxed;

use super::Ivf;
use super::query::{Near, keep};
use crate::engine::hnsw::{Search, finish};
use crate::error::Result;

/// What a part of a search finds. It is the k nearest, or every row
/// within a radius.
#[derive(Debug, Clone, Copy)]
pub enum Wanted {
    /// The k nearest.
    Nearest(usize),
    /// Every row within the radius.
    Within(f32),
}

impl Ivf {
    /// The cuts of the lists a search for `wanted` near `q` probes,
    /// `probes` or the index's NPROBE, into up to `most` parts. None if
    /// they make fewer than two parts, or if the search is not cut.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a vector of the wrong length; a poisoned lock.
    pub fn part_cuts(&self, q: &[f32], (wanted, probes): (Wanted, Option<usize>), most: usize) -> Result<Option<Vec<Vec<u8>>>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let state = self.snapshot()?;
        if self.reranked(&state, wanted) {
            return Ok(None);
        }
        let probes = inner.probes(probes, state.heads.len());
        let parts = most.min(probes);
        if parts < 2 {
            return Ok(None);
        }
        let mut order = Vec::new();
        inner.order(&state, q, &mut order);
        // Part i ends at the probed list i * probes / parts, rounded up.
        let ends = (1..parts).filter_map(|i| i.checked_mul(probes).map(|n| n.div_ceil(parts)));
        let print = state.fingerprint.get_or_init(|| super::logged::fingerprint_of(&state)).to_be_bytes();
        let cut = |end: usize| {
            let (_, at) = order.get(end.checked_sub(1)?)?;
            Some([u64::try_from(end).ok()?.to_be_bytes(), u64::try_from(*at).ok()?.to_be_bytes(), print].concat())
        };
        Ok(Some(ends.filter_map(cut).collect()))
    }

    /// Part `n` of a search for `wanted` near `q`, cut at `cuts`, of the
    /// rows `search.filter` takes: its rows, nearest first and then by
    /// row. None if `cuts` are not lists it probes in order, if `n` is past
    /// the last part, if the search is not cut, or if the filter refused an
    /// entry of the part's lists in a search of the k nearest.
    ///
    /// # Errors
    ///
    /// As `nearest`.
    pub fn part(&self, q: &[f32], wanted: Wanted, search: Search<'_>, (cuts, n): (&[Vec<u8>], usize)) -> Result<Option<Vec<(f32, u64)>>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let Search { probes, mut filter, .. } = search;
        let state = self.snapshot()?;
        if self.reranked(&state, wanted) {
            return Ok(None);
        }
        let probes = inner.probes(probes, state.heads.len());
        let mut b = inner.buffers();
        inner.order(&state, q, &mut b.order);
        let order = std::mem::take(&mut b.order);
        let print = *state.fingerprint.get_or_init(|| super::logged::fingerprint_of(&state));
        let Some(lists) = part_lists(order.get(..probes).unwrap_or_default(), (cuts, print), n) else {
            b.order = order;
            inner.give(b);
            return Ok(None);
        };
        let (mut heap, mut found, mut refused) = (BinaryHeap::new(), Vec::new(), false);
        let probe = inner.metric.probe(q);
        let mut scanned = Ok(());
        for (_, at) in lists {
            let mut sink = |near: Near| match wanted {
                Wanted::Nearest(k) => keep(&mut heap, near, k),
                Wanted::Within(radius) => found.extend((near.distance <= radius).then_some((near.distance, near.row))),
            };
            match inner.scan(&state, (probe, *at), &mut b, (&mut filter, &mut sink)) {
                Ok((held, taken)) => refused |= taken < held,
                Err(error) => scanned = Err(error),
            }
            if scanned.is_err() {
                break;
            }
        }
        drop(state);
        b.order = order;
        inner.give(b);
        scanned?;
        let (found, k) = match wanted {
            Wanted::Nearest(_) if refused => return Ok(None),
            Wanted::Nearest(k) => (heap.into_iter().map(|near| (near.distance, near.row)).collect(), k),
            Wanted::Within(_) => (found, usize::MAX),
        };
        let mut found: Vec<(f32, u64)> = found;
        finish(&mut found, None, k);
        Ok(Some(found))
    }

    /// Whether a search for `wanted` of `state` gives its candidates
    /// re-ranked, the k nearest of a quantized index set to re-rank.
    fn reranked(&self, state: &super::Shape, wanted: Wanted) -> bool {
        let nearest = matches!(wanted, Wanted::Nearest(_));
        nearest && state.codec.is_some() && self.inner.tuning.rerank.load(Relaxed)
    }
}

/// The fields of a cut, its end, its last list and its fingerprint.
const CUT_FIELDS: usize = 3;

/// The lists of part `n` of `order`, the lists probed, cut at `cuts` by a
/// copy of fingerprint `print`. None if a cut is not of `print`, ends past
/// `order` or where `order` has another list, or the cuts do not ascend,
/// or if `n` is past the last part.
pub(super) fn part_lists<'a>(order: &'a [(f32, usize)], (cuts, print): (&[Vec<u8>], u64), n: usize) -> Option<&'a [(f32, usize)]> {
    let mut ends = Vec::with_capacity(cuts.len());
    for cut in cuts {
        let (words, rest) = cut.as_chunks::<8>();
        let [end, list, theirs] = <[[u8; 8]; CUT_FIELDS]>::try_from(words).ok().filter(|_| rest.is_empty())?.map(u64::from_be_bytes);
        let end = usize::try_from(end).ok()?;
        let (_, at) = order.get(end.checked_sub(1)?)?;
        if theirs != print || u64::try_from(*at).ok()? != list || ends.last().is_some_and(|last| *last >= end) {
            return None;
        }
        ends.push(end);
    }
    let start = match n.checked_sub(1) {
        Some(before) => *ends.get(before)?,
        None => 0,
    };
    let end = if n == ends.len() { order.len() } else { *ends.get(n)? };
    order.get(start..end)
}
