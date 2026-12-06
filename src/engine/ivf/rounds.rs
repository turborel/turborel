//! \[DESIGN\] (RULES.md D1580, D1579) A search of the k nearest in rounds.
//! The serial search (`query.rs`) scans its lists one at a time in their
//! order and, before each list past the first NPROBE, stops once its heap
//! holds the W it keeps and its filter has taken as many entries as those
//! NPROBE lists held. W is k, or k times RERANK_FACTOR of a quantized index
//! set to re-rank, and ORDER_WIDENING times that where its codes' measure
//! only ranks (D2790), so that of an index not set to re-rank too. Its heap
//! holds the W least by distance and then row of every entry the filter
//! took. Of an index not re-ranked whose W is so widened the serial search
//! gives the k of the W nearest decoded.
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
//! by row alike. The lists read past the stop are dropped whole. Where the
//! serial search measures its W again decoded, each part gives each of its
//! W's decoded distance too, and the asker keeps the k of the W nearest by
//! those, as the serial search does.

use std::collections::BinaryHeap;
use std::sync::atomic::Ordering::Relaxed;

use super::Ivf;
use super::parts::{Wanted, cuts_of, part_lists};
use super::query::{keep, settled};
use crate::engine::hnsw::{Codec, Gauge, RERANK_FACTOR, Search};
use crate::error::Result;
use crate::storage::Tally;

/// What a round's part found of its one list, the W least its filter took
/// and its tally, and the list's place in the search's order. A part of no
/// list, the last part of a round, has neither.
#[derive(Debug, Clone, PartialEq)]
pub struct Rounded {
    /// The W least of its list, by distance and then row.
    pub found: Vec<(f32, u64)>,
    /// Each of `found`'s distance decoded, in its order, where the search
    /// measures its W again decoded (D2790); else none.
    pub settled: Vec<f32>,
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
        /// The rows it gives of the W, k of a W measured again decoded
        /// (D2790), nearest by their decoded distances, else the W.
        kept: usize,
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
    /// The W a search of the k nearest measured by `gauge` keeps, as the
    /// serial search's heap does, and whether it measures them again
    /// decoded (D2790).
    fn kept(&self, k: usize, coded: bool, gauge: Gauge<'_>) -> (usize, bool) {
        let rerank = self.inner.tuning.rerank.load(Relaxed);
        let again = coded && gauge.decodes_pool(rerank);
        let pool = k.saturating_mul(RERANK_FACTOR).saturating_mul(gauge.widening());
        (if coded && (rerank || again) { pool } else { k }, again)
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
        let scorer = state.codec.as_deref().and_then(|c| c.scorer(q, &inner.metric));
        let gauge = Gauge::of(&inner.metric, inner.metric.probe(q), (scorer.as_ref(), false));
        let (wanted, again) = self.kept(k, state.codec.is_some(), gauge);
        let width = if again { state.codec.as_deref().map_or(0, Codec::code_bytes) } else { 0 };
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
        let mut pool = std::mem::take(&mut b.codes);
        pool.clear();
        pool.resize(wanted.saturating_mul(width), 0);
        let mut heap = BinaryHeap::new();
        // Each part measures as the serial search does (D2790), so their
        // distances merge as its heap's.
        let scanned = match lists.first() {
            Some((_, at)) => {
                let mut sink = |near, code: &[u8]| keep(&mut heap, near, (wanted, again.then_some((pool.as_mut_slice(), code, width))));
                inner.scan(&state, (gauge, *at), &mut b, (&mut filter, &mut sink)).map(Some)
            }
            None => Ok(None),
        };
        let mut near = heap.into_vec();
        near.sort_unstable();
        let settled = match state.codec.as_deref().filter(|_| again) {
            Some(codec) => {
                b.vector.resize(inner.dims, 0.0);
                near.iter().map(|each| settled(each, (codec, gauge), (&pool, width), &mut b.vector)).collect()
            }
            None => Vec::new(),
        };
        drop(scorer);
        drop(state);
        (b.order, b.codes) = (order, pool);
        inner.give(b);
        let list = scanned?.map(|(held, taken)| (place, Tally { held, taken }));
        Ok(Some(Rounded { found: near.iter().map(|each| (each.distance, each.row)).collect(), settled, list }))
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
        let scorer = state.codec.as_deref().and_then(|c| c.scorer(q, &inner.metric));
        let gauge = Gauge::of(&inner.metric, inner.metric.probe(q), (scorer.as_ref(), false));
        let (wanted, again) = self.kept(k, state.codec.is_some(), gauge);
        drop(scorer);
        let probes = inner.probes(probes, lists, Wanted::Nearest(k));
        let read = tallies.len();
        if let Some(lists) = stop_at(tallies, (probes, wanted), lists) {
            return Ok(Widened::Stop { lists, wanted, kept: if again { k } else { wanted } });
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
