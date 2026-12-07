//! \[DESIGN\] (RULES.md D1580) An IVF search cut into parts, each part a
//! run of its lists, searched apart. The lists are ordered by their
//! centroids' distance from the query, then list number (`Inner::order`).
//! A cut is the run's start and bound in that order, where its part ends,
//! the number of the part's last list, and the fingerprint of the copy
//! that cut, each a u64 big-endian. Every cut of a search shares its start
//! and bound, so the cuts ascend as the parts do. Copies of one
//! fingerprint hold the same centroids, so they order the lists alike, and
//! the log puts each row in the same list of every copy (`logged.rs`). A
//! copy whose fingerprint is not the cut's, as one the log has not yet
//! brought what its primary trained, declines the part. So a member of a
//! replica group searching a part another cut searches the same lists, and
//! finds the same rows (RULES.md D1584).
//!
//! A search within a radius scans the lists it reaches and no more
//! (`covered.rs`), so it is cut into runs of them whatever its filter
//! refuses. A run ends at a list it reaches, and its part reads the lists
//! of the run whose covering radii leave them open, so its parts' rows
//! together are the serial search's. A search of the k
//! nearest widens past those lists while its filter refuses entries, so
//! it is searched in rounds of one list a part (`rounds.rs`).

use super::query::Near;
use super::{Ivf, Reach};
use crate::engine::hnsw::{Gauge, Search, finish};
use crate::error::Result;

/// What a part of a search finds. It is the k nearest, or every row
/// within a radius.
#[derive(Debug, Clone, Copy)]
pub enum Wanted {
    /// The k nearest.
    Nearest(usize),
    /// Every row within the radius, of the lists reached so.
    Within(f32, Reach),
}

impl Ivf {
    /// The cuts of a search for `wanted` near `q` probing `probes` lists,
    /// or the index's NPROBE. Within a radius, the lists it reaches cut
    /// into up to `most` runs. Of the k nearest, the first of its rounds, a list a
    /// part (`rounds.rs`). None if they make fewer than two parts, or
    /// before the index is trained.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a vector of the wrong length; a poisoned lock.
    pub fn part_cuts(&self, q: &[f32], (wanted, probes): (Wanted, Option<usize>), most: usize) -> Result<Option<Vec<Vec<u8>>>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let state = self.snapshot()?;
        if state.centroids.is_empty() {
            return Ok(None);
        }
        let probes = inner.probes(probes, state.heads.len());
        let mut order = Vec::new();
        inner.order(&state, q, &mut order);
        let reached = match wanted {
            Wanted::Within(radius, reach) => inner.reached(&state, &order, (radius, reach), probes),
            Wanted::Nearest(_) => (0..probes).collect(),
        };
        let parts = match wanted {
            Wanted::Within(..) => most.min(reached.len()),
            Wanted::Nearest(_) => probes,
        };
        if parts < 2 {
            return Ok(None);
        }
        let print = *state.fingerprint.get_or_init(|| super::logged::fingerprint_of(&state));
        // Run i ends past the reached list i * reached / parts, rounded up.
        let past = |k: usize| k.checked_sub(1).and_then(|k| reached.get(k)).map(|n| n.saturating_add(1));
        let ends: Vec<usize> = match wanted {
            Wanted::Within(..) => {
                (1..parts).filter_map(|i| i.checked_mul(reached.len()).map(|n| n.div_ceil(parts))).filter_map(past).collect()
            }
            Wanted::Nearest(_) => (1..=probes).collect(),
        };
        let bound = past(reached.len()).unwrap_or(0);
        Ok(Some(cuts_of(&order, (0, bound), &ends, print)))
    }

    /// Part `n` of a search within `radius` of `q`, cut at `cuts`, of the
    /// rows `search.filter` takes, nearest first and then by row. None if
    /// `cuts` are not lists it orders so, or if `n` is past the last part.
    ///
    /// # Errors
    ///
    /// As `range`.
    pub fn part(&self, q: &[f32], radius: f32, search: Search<'_>, (cuts, n): (&[Vec<u8>], usize)) -> Result<Option<Vec<(f32, u64)>>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let Search { mut filter, .. } = search;
        let state = self.snapshot()?;
        let mut b = inner.buffers();
        inner.order(&state, q, &mut b.order);
        let order = std::mem::take(&mut b.order);
        let print = *state.fingerprint.get_or_init(|| super::logged::fingerprint_of(&state));
        let Some((_, lists)) = part_lists(&order, (cuts, print), n) else {
            b.order = order;
            inner.give(b);
            return Ok(None);
        };
        let mut found = Vec::new();
        let scorer = state.codec.as_deref().and_then(|c| c.scorer(q, &inner.metric));
        let gauge = Gauge::of(&inner.metric, inner.metric.probe(q), (scorer.as_ref(), true));
        let mut scanned = Ok(());
        for (_, at) in lists.iter().filter(|o| inner.open(&state, **o, radius)) {
            let mut sink = |near: Near, _: &[u8]| found.extend((near.distance <= radius).then_some((near.distance, near.row)));
            scanned = inner.scan(&state, (gauge, *at), &mut b, (&mut filter, &mut sink)).map(drop);
            if scanned.is_err() {
                break;
            }
        }
        drop(scorer);
        drop(state);
        b.order = order;
        inner.give(b);
        scanned?;
        finish(&mut found, None, usize::MAX);
        Ok(Some(found))
    }
}

/// The fields of a cut, its run's start and bound, its end, its last list
/// and its fingerprint.
const CUT_FIELDS: usize = 5;
/// The bytes of each field, a u64 big-endian.
const FIELD_BYTES: usize = size_of::<u64>();

/// The cuts of the run `start..bound` of `order` at `ends`, positions in
/// `order` past `start`, by a copy of fingerprint `print`.
pub(super) fn cuts_of(order: &[(f32, usize)], (start, bound): (usize, usize), ends: &[usize], print: u64) -> Vec<Vec<u8>> {
    let cut = |end: &usize| {
        let (_, at) = order.get(end.checked_sub(1)?)?;
        let [Some(start), Some(bound), Some(end), Some(list)] = [start, bound, *end, *at].map(|n| u64::try_from(n).ok()) else {
            return None;
        };
        Some([start, bound, end, list, print].map(u64::to_be_bytes).concat())
    };
    ends.iter().filter_map(cut).collect()
}

/// A cut's fields, its run's start and bound, its end and its last list,
/// and its fingerprint. None if it is not five u64s, or a place is past
/// what a usize holds.
fn fields(cut: &[u8]) -> Option<([usize; 4], u64)> {
    let (words, rest) = cut.as_chunks::<FIELD_BYTES>();
    let [start, bound, end, list, print] =
        <[[u8; FIELD_BYTES]; CUT_FIELDS]>::try_from(words).ok().filter(|_| rest.is_empty())?.map(u64::from_be_bytes);
    let [Ok(start), Ok(bound), Ok(end), Ok(list)] = [start, bound, end, list].map(usize::try_from) else { return None };
    Some(([start, bound, end, list], print))
}

/// The run of `order` part `n` reads, cut at `cuts` by a copy of
/// fingerprint `print`, its first place in `order` and its lists. None if
/// a cut is not of `print`, the cuts' runs differ or reach past `order`, a
/// cut ends where `order` has another list or outside its run, the cuts do
/// not ascend, or `n` is past the last part.
pub(super) fn part_lists<'a>(order: &'a [(f32, usize)], (cuts, print): (&[Vec<u8>], u64), n: usize) -> Option<(usize, &'a [(f32, usize)])> {
    let (mut ends, mut run) = (Vec::with_capacity(cuts.len()), None);
    for cut in cuts {
        let ([start, bound, end, list], theirs) = fields(cut)?;
        let (_, at) = order.get(end.checked_sub(1)?)?;
        let within = start < end && end <= bound && ends.last().is_none_or(|last| *last < end);
        let first = *run.get_or_insert((start, bound));
        if theirs != print || *at != list || !within || first != (start, bound) {
            return None;
        }
        ends.push(end);
    }
    let (start, bound) = run?;
    let from = match n.checked_sub(1) {
        Some(before) => *ends.get(before)?,
        None => start,
    };
    let to = if n == ends.len() { bound } else { *ends.get(n)? };
    Some((from, order.get(from..to)?))
}
