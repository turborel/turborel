//! \[DESIGN\] (RULES.md D1580, D1579) A search of the k nearest in rounds.
//! The serial search (`query.rs`) scans its lists one at a time in their
//! order and, before each list past the first NPROBE, stops once its heap
//! holds the W it keeps and its filter has taken as many entries as those
//! NPROBE lists held. W is k, or k times RERANK_FACTOR of a quantized index
//! set to re-rank. Its heap holds the W least by distance and then row of
//! every entry the filter took.
//!
//! In rounds, each part is one list. It gives the W least its filter took
//! of the list, by distance and then row, and its tally, the live entries
//! the list held and those its filter took. The first round is the NPROBE
//! lists. After each round the asker replays the serial stop list by list
//! over the tallies (`stop_at`), and if the serial search would scan past
//! the lists read, the next round reads as many lists again, so it reads
//! at most twice the lists the serial search scans, in rounds of one more
//! than the doublings of NPROBE that cover them. The least W of the lists
//! before the stop, by distance and then row, are the serial heap's, as
//! each list's least W hold every entry of the heap from that list, ties
//! by row alike. The lists read past the stop are dropped whole.

use std::collections::BinaryHeap;
use std::sync::atomic::Ordering::Relaxed;

use super::Ivf;
use super::parts::{cuts_of, nearest_of, part_lists};
use super::query::keep;
use crate::engine::hnsw::{RERANK_FACTOR, Search};
use crate::error::Result;
use crate::storage::Tally;

/// What a round's part found of its one list, the W least its filter took
/// and its tally, and the list's place in the search's order. A part of no
/// list, the last part of a round, has neither.
#[derive(Debug, Clone, PartialEq)]
pub struct Rounded {
    /// The W least of its list, by distance and then row.
    pub found: Vec<(f32, u64)>,
    /// Its list's place in the order and its tally, none of a part of no
    /// list.
    pub list: Option<(usize, Tally)>,
}

/// Where a search in rounds stands after the lists of `Tally`s read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Widened {
    /// The serial search stops before the list of this place, keeping W.
    Stop {
        /// The lists it scans, the first of them.
        lists: usize,
        /// The W its heap keeps.
        wanted: usize,
    },
    /// It scans past the lists read, so the next round reads these cuts.
    More {
        /// The next round's cuts, a list a part.
        cuts: Vec<Vec<u8>>,
        /// The W its heap keeps, all of which the lists read past this
        /// round may yet displace.
        wanted: usize,
    },
}

impl Ivf {
    /// The W a search of the k nearest keeps, as the serial search's heap
    /// does.
    fn kept(&self, k: usize, coded: bool) -> usize {
        if coded && self.inner.tuning.rerank.load(Relaxed) { k.saturating_mul(RERANK_FACTOR) } else { k }
    }

    /// Part `n` of a round of a search for the `k` nearest to `q`, cut at
    /// `cuts`, of the rows `search.filter` takes. None if `cuts` are not of
    /// lists it orders so, a part holds more than one list, or `n` is past
    /// the last part.
    ///
    /// # Errors
    ///
    /// As `nearest`.
    pub fn round_part(&self, q: &[f32], k: usize, search: Search<'_>, (cuts, n): (&[Vec<u8>], usize)) -> Result<Option<Rounded>> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let Search { mut filter, .. } = search;
        let state = self.snapshot()?;
        let wanted = self.kept(k, state.codec.is_some());
        let mut b = inner.buffers();
        inner.order(&state, q, &mut b.order);
        let order = std::mem::take(&mut b.order);
        let print = *state.fingerprint.get_or_init(|| super::logged::fingerprint_of(&state));
        let run = part_lists(&order, (cuts, print), n).filter(|(_, lists)| lists.len() <= 1);
        let Some((place, lists)) = run else {
            b.order = order;
            inner.give(b);
            return Ok(None);
        };
        let mut heap = BinaryHeap::new();
        let scanned = match lists.first() {
            Some((_, at)) => {
                let probe = inner.metric.probe(q);
                inner.scan(&state, (probe, *at), &mut b, (&mut filter, &mut |near| keep(&mut heap, near, wanted))).map(Some)
            }
            None => Ok(None),
        };
        drop(state);
        b.order = order;
        inner.give(b);
        let list = scanned?.map(|(held, taken)| (place, Tally { held, taken }));
        Ok(Some(Rounded { found: nearest_of(heap, wanted), list }))
    }

    /// Where a search for the `k` nearest to `q` probing `probes` lists, or
    /// the index's NPROBE, stands after the lists of `tallies`, read in its
    /// order from the first.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a vector of the wrong length; a poisoned lock.
    pub fn widened(&self, q: &[f32], (k, probes): (usize, Option<usize>), tallies: &[Tally]) -> Result<Widened> {
        let inner = &*self.inner;
        inner.metric.check(q, inner.dims)?;
        let state = self.snapshot()?;
        let lists = state.heads.len();
        let (probes, wanted) = (inner.probes(probes, lists), self.kept(k, state.codec.is_some()));
        let read = tallies.len();
        if let Some(lists) = stop_at(tallies, (probes, wanted), lists) {
            return Ok(Widened::Stop { lists, wanted });
        }
        let bound = read.saturating_mul(2).min(lists);
        let mut order = Vec::new();
        inner.order(&state, q, &mut order);
        let print = *state.fingerprint.get_or_init(|| super::logged::fingerprint_of(&state));
        let ends: Vec<usize> = (read.saturating_add(1)..=bound).collect();
        Ok(Widened::More { cuts: cuts_of(&order, (read, bound), &ends, print), wanted })
    }
}

/// \[DESIGN\] (RULES.md D1580) Where the serial search of `lists` lists,
/// probing `probes` and keeping `wanted`, stops, given the tallies of its
/// first lists in order: the least place `n` past the first `probes` at
/// which the entries its filter took reach both `wanted` and the live
/// entries of the first `probes` lists, else every list. None if the
/// tallies end before it is known. Before each list `n` the serial search
/// stops if `n >= probes && heap >= wanted && taken >= quota`, and its
/// heap holds as many as it took, up to `wanted`.
pub(super) fn stop_at(tallies: &[Tally], (probes, wanted): (usize, usize), lists: usize) -> Option<usize> {
    let quota = tallies.iter().take(probes).fold(0_u64, |q, t| q.saturating_add(t.held));
    let wanted = u64::try_from(wanted).unwrap_or(u64::MAX);
    let mut taken = 0_u64;
    for n in 0..lists {
        if n >= probes && taken >= wanted && taken >= quota {
            return Some(n);
        }
        taken = taken.saturating_add(tallies.get(n)?.taken);
    }
    Some(lists)
}
