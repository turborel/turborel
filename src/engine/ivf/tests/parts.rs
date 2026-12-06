//! Tests of an IVF search cut into parts of its lists (RULES.md D1580). A
//! search within a radius is cut into runs of the lists it probes, whose
//! rows merged by distance and then row are the serial search's. A search
//! of the k nearest is searched in rounds of a list a part, whose least
//! candidates before the serial search's stop are the serial search's,
//! however its filter refuses entries. A copy holding the rows in other
//! orders, cut where the first was cut, finds the same rows in each part.

use super::*;
use crate::engine::hnsw::RERANK_FACTOR;
use crate::engine::hnsw::scored::ORDER_WIDENING;
use crate::engine::ivf::parts::{Wanted, part_lists};
use crate::engine::ivf::rounds::{Rounded, Widened, stop_at};
use crate::index::vector::codec_quantizer;
use crate::storage::Tally;
use crate::vector::metric::{EUCLIDEAN_SQUARED, built_in_metrics, metric_named};
use crate::vector::quantizer::{BQ, built_in_quantizers, quantizer_named};

/// A trained index of `flat`, rows numbered from 0, set to re-rank if
/// `rerank`, coded by `quantizer` if given, and its copy given the rows
/// last first and the state it trained.
fn pair(flat: &[f32], dims: usize, quantizer: Option<&Arc<dyn Quantizer>>, rerank: bool) -> (Ivf, Ivf) {
    let make = || {
        let budget = MemoryBudget::new(usize::MAX);
        let (pool, file) = pages(&budget);
        Ivf::create(pool, file, &Config { rerank, ..config(dims) }, (euclidean(), quantizer.cloned()), &budget).unwrap()
    };
    let (ivf, copy) = (make(), make());
    copy.follow(true);
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        ivf.insert(v, row(i)).unwrap();
    }
    for (i, v) in flat.chunks_exact(dims).enumerate().rev() {
        copy.insert(v, row(i)).unwrap();
    }
    assert!(ivf.maintain().unwrap());
    copy.train_as(&ivf.trained().unwrap().1).unwrap();
    (ivf, copy)
}

/// A filter taking the rows whose cluster of 20 is a multiple of `share`,
/// none of a share of 0.
fn taking(share: u64) -> impl FnMut(u64) -> bool {
    move |r: u64| share > 0 && r.checked_div(20).is_some_and(|c| c.is_multiple_of(share))
}

/// Each part of `ivf`'s search within `radius` of `q`, probing `probes`,
/// cut at `cuts`; none for a part refused.
fn parts(ivf: &Ivf, q: &[f32], (radius, probes): (f32, usize), cuts: &[Vec<u8>]) -> Vec<Option<Vec<(f32, u64)>>> {
    (0..=cuts.len()).map(|n| ivf.part(q, radius, Search { probes: Some(probes), ..Search::default() }, (cuts, n)).unwrap()).collect()
}

/// The rows of `parts`, merged by distance and then row, the first `k`.
fn merged(parts: &[Option<Vec<(f32, u64)>>], k: usize) -> Vec<(f32, u64)> {
    let mut all: Vec<(f32, u64)> = parts.iter().flatten().flatten().copied().collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    all.truncate(k);
    all
}

/// Each part of one round of `ivf`'s search for the `k` nearest to `q`
/// cut at `cuts`, of the rows a filter of `share` takes; none for a part
/// refused.
fn round(ivf: &Ivf, q: &[f32], (k, probes, share): (usize, usize, u64), cuts: &[Vec<u8>]) -> Vec<Option<Rounded>> {
    let each = |n: usize| {
        let mut keep = taking(share);
        let search = Search { probes: Some(probes), filter: Some(&mut keep), ..Search::default() };
        ivf.round_part(q, k, search, (cuts, n)).unwrap()
    };
    (0..=cuts.len()).map(each).collect()
}

/// \[DESIGN\] (RULES.md D1580) `ivf`'s search for the `k` nearest to `q`,
/// probing `probes`, of the rows a filter of `share` takes, in rounds as
/// an asker gathers them, and its rounds. None if a part is refused.
fn in_rounds(ivf: &Ivf, q: &[f32], (k, probes, share): (usize, usize, u64)) -> Option<(Vec<(f32, u64)>, usize)> {
    let mut cuts = ivf.part_cuts(q, (Wanted::Nearest(k), Some(probes)), 2).unwrap()?;
    let (mut held, mut tallies, mut rounds) = (Vec::new(), Vec::<Tally>::new(), 0_usize);
    loop {
        rounds = rounds.saturating_add(1);
        for part in round(ivf, q, (k, probes, share), &cuts) {
            let Rounded { found, settled, list } = part?;
            if let Some((place, tally)) = list {
                assert_eq!(place, tallies.len(), "the lists come in their order");
                tallies.push(tally);
                let settled = settled.into_iter().map(Some).chain(std::iter::repeat(None));
                held.extend(found.into_iter().zip(settled).map(|((d, row), s)| (d, row, place, s.unwrap_or(d))));
            }
        }
        match ivf.widened(q, (k, Some(probes)), &tallies).unwrap() {
            Widened::Stop { lists, wanted, kept } => {
                held.retain(|c| c.2 < lists);
                held.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                held.truncate(wanted);
                if kept < held.len() {
                    for c in &mut held {
                        c.0 = c.3;
                    }
                    held.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    held.truncate(kept);
                }
                return Some((held.into_iter().map(|(d, row, _, _)| (d, row)).collect(), rounds));
            }
            Widened::More { cuts: next, .. } => cuts = next,
        }
    }
}

/// The serial search for the `k` nearest to `q`, probing `probes`, of the
/// rows a filter of `share` takes.
fn serial(ivf: &Ivf, q: &[f32], (k, probes, share): (usize, usize, u64)) -> Vec<(f32, u64)> {
    let mut keep = taking(share);
    ivf.nearest(q, k, Search { probes: Some(probes), filter: Some(&mut keep), ..Search::default() }).unwrap()
}

/// Verifies: [DESIGN] RULES.md D1580, D1579, D1570. The ten nearest in
/// rounds are the serial search's rows at its distances, the first round
/// its NPROBE lists a part each, in one round unfiltered. Every row
/// within a radius, cut into two to five parts of the lists probed at cuts
/// that ascend as their bytes do, merged by distance and then row, are the
/// serial search's. A copy given the rows last first, cut at the first's
/// cuts, finds the same rows in each part.
#[test]
fn the_parts_merged_are_the_serial_search() {
    let dims = 16;
    let flat = clustered(4_000, dims, 30, 83);
    let (ivf, copy) = pair(&flat, dims, None, true);
    let probes = 8;
    for n in 0..12 {
        let q = flat.chunks_exact(dims).step_by(211).nth(n).unwrap();
        let alone = serial(&ivf, q, (10, probes, 1));
        let cuts = ivf.part_cuts(q, (Wanted::Nearest(10), Some(probes)), 3).unwrap().unwrap();
        assert_eq!(cuts.len(), probes, "a part a list probed, query {n}");
        assert_eq!(in_rounds(&ivf, q, (10, probes, 1)), Some((alone.clone(), 1)), "query {n}");
        assert_eq!(round(&ivf, q, (10, probes, 1), &cuts), round(&copy, q, (10, probes, 1), &cuts), "the copy's round, query {n}");
        let ranged = alone.last().map_or(0.0, |(d, _)| *d);
        let within = ivf.range(q, (ranged, Reach::All), Search { probes: Some(probes), ..Search::default() }).unwrap();
        for most in 2..=5 {
            let runs = ivf.part_cuts(q, (Wanted::Within(ranged, Reach::All), Some(probes)), most).unwrap().unwrap();
            assert_eq!(runs.len(), most.checked_sub(1).unwrap(), "query {n}, {most} parts");
            assert!(runs.windows(2).all(|pair| pair[0] < pair[1]), "the cuts ascend, query {n}");
            let inside = parts(&ivf, q, (ranged, probes), &runs);
            assert_eq!(merged(&inside, usize::MAX), within, "within a radius, query {n}");
            assert_eq!(inside, parts(&copy, q, (ranged, probes), &runs), "the copy's parts, query {n}");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1580, D1579. The ten nearest in rounds,
/// of filters that refuse none, few, most and all of the entries, and
/// asked more rows than qualify, are the serial search's rows in its
/// order. A filter refusing most widens past the first round, as the
/// serial search widens past its lists, and one refusing all reads every
/// list. A search within a radius is cut whatever its filter refuses, its
/// rows those of the filtered serial search.
#[test]
fn rounds_widen_as_the_serial_search_does() {
    let dims = 8;
    let flat = clustered(3_000, dims, 20, 89);
    let (ivf, _) = pair(&flat, dims, None, true);
    for (k, share) in [(10, 1), (10, 2), (10, 5), (10, 0), (2_900, 3), (60, 149)] {
        for q in flat.chunks_exact(dims).step_by(577) {
            let (found, rounds) = in_rounds(&ivf, q, (k, 6, share)).unwrap();
            assert_eq!(found, serial(&ivf, q, (k, 6, share)), "{k} nearest, share {share}");
            let wider = share != 1 && share != 2;
            assert!(!wider || rounds > 1, "share {share} widens past the first round");
        }
    }
    let q = &flat[..dims];
    let lists = ivf.shape().unwrap().0;
    let tallies: Vec<Tally> = (0..lists).map(|_| Tally { held: 1, taken: 0 }).collect();
    assert_eq!(
        ivf.widened(q, (10, Some(6)), &tallies).unwrap(),
        Widened::Stop { lists, wanted: 10, kept: 10 },
        "refusing all reads every list"
    );
    let cuts = ivf.part_cuts(q, (Wanted::Within(0.5, Reach::All), Some(6)), 3).unwrap().unwrap();
    let mut keep = taking(2);
    let alone = ivf.range(q, (0.5, Reach::All), Search { probes: Some(6), filter: Some(&mut keep), ..Search::default() }).unwrap();
    let inside: Vec<_> = (0..3)
        .map(|n| {
            let mut kept_by = taking(2);
            ivf.part(q, 0.5, Search { probes: Some(6), filter: Some(&mut kept_by), ..Search::default() }, (&cuts, n)).unwrap()
        })
        .collect();
    assert!(inside.iter().all(Option::is_some));
    assert_eq!(merged(&inside, usize::MAX), alone);
}

/// Verifies: [DESIGN] RULES.md D1580, the boundaries of cutting. One part
/// asked within a radius, one list probed, and an untrained index of one
/// list are not cut. A quantized index re-ranking is searched in rounds
/// too, keeping RERANK_FACTOR times the rows asked, as its serial search
/// does, filtered or not, as is one not re-ranking.
#[test]
fn a_search_is_cut_only_into_two_parts_or_more() {
    let dims = 8;
    let flat = clustered(3_000, dims, 20, 97);
    let (ivf, _) = pair(&flat, dims, None, true);
    let q = &flat[..dims];
    let near = Wanted::Nearest(10);
    assert_eq!(ivf.part_cuts(q, (Wanted::Within(0.5, Reach::All), Some(6)), 1).unwrap(), None, "one part");
    assert_eq!(ivf.part_cuts(q, (near, Some(1)), 4).unwrap(), None, "one list probed");
    assert_eq!(ivf.part_cuts(q, (near, Some(3)), 8).unwrap().map(|c| c.len()), Some(3), "a part a list");
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let small = Ivf::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    small.insert(q, 1).unwrap();
    assert_eq!(small.part_cuts(q, (near, None), 4).unwrap(), None, "untrained");
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    for rerank in [true, false] {
        let (coded, _) = pair(&flat, dims, Some(&sq8), rerank);
        for share in [1, 3] {
            let (found, _) = in_rounds(&coded, q, (10, 6, share)).unwrap();
            let alone = serial(&coded, q, (10, 6, share));
            assert_eq!(found, alone, "coded, re-ranked {rerank}, share {share}");
            let kept = if rerank { 10 * RERANK_FACTOR } else { 10 };
            assert_eq!(found.len(), kept, "keeps as its serial search does");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D2790, D1580. Of BQ, whose Hamming distance
/// only ranks, a search in rounds keeps ORDER_WIDENING times the pool by
/// Hamming distance, as its serial search does, and not re-ranked gives
/// the k of that pool nearest decoded, each part giving its pool's decoded
/// distances. Its rows and distances are the serial search's, filtered or
/// not, re-ranked or not.
#[test]
fn rounds_of_bq_widen_and_settle_as_the_serial_search_does_d2790() {
    let dims = 16;
    let flat = clustered(3_000, dims, 20, 101);
    let metric = metric_named(&built_in_metrics(), EUCLIDEAN_SQUARED).unwrap();
    let bq = codec_quantizer(quantizer_named(&built_in_quantizers(), BQ).unwrap(), metric, 0);
    for rerank in [true, false] {
        let (coded, _) = pair(&flat, dims, Some(&bq), rerank);
        for q in flat.chunks_exact(dims).step_by(509) {
            for share in [1, 3] {
                let (found, _) = in_rounds(&coded, q, (10, 6, share)).unwrap();
                assert_eq!(found, serial(&coded, q, (10, 6, share)), "re-ranked {rerank}, share {share}");
                let kept = if rerank { 10 * RERANK_FACTOR * ORDER_WIDENING } else { 10 };
                assert_eq!(found.len(), kept, "keeps as its serial search does");
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1580 (`stop_at`, MC/DC of the stop). The
/// serial search stops before list n only once n is past its NPROBE, its
/// filter took the W it keeps, and took as many as its NPROBE lists held.
/// Each condition alone keeps it scanning; tallies that end first leave
/// the stop unknown; with none of them met it scans every list.
#[test]
fn rounds_stop_where_the_serial_search_stops() {
    let tally = |held, taken| Tally { held, taken };
    let full = [tally(4, 4), tally(4, 4), tally(4, 4), tally(4, 4)];
    assert_eq!(stop_at(&full, (2, 8), 4), Some(2), "every condition met at the NPROBE");
    let empty_third = [tally(4, 4), tally(4, 4), tally(0, 0), tally(4, 4)];
    assert_eq!(stop_at(&empty_third, (3, 8), 4), Some(3), "n short of NPROBE alone keeps it scanning");
    assert_eq!(stop_at(&full, (2, 9), 4), Some(3), "fewer taken than W alone keeps it scanning");
    let refused = [tally(4, 2), tally(4, 2), tally(4, 4), tally(4, 4)];
    assert_eq!(stop_at(&refused, (2, 2), 4), Some(3), "fewer taken than the NPROBE lists held alone keeps it scanning");
    assert_eq!(stop_at(&refused[..2], (2, 2), 4), None, "the tallies end before the stop");
    assert_eq!(stop_at(&[tally(4, 0); 4], (2, 1), 4), Some(4), "none taken, every list");
    assert_eq!(stop_at(&[], (0, 0), 0), Some(0), "no list");
}

/// The lists probed in order, of lists 7, 2, 9, 4 and 0.
const LISTED: [usize; 5] = [7, 2, 9, 4, 0];

/// The order of `LISTED`, each at its place as its distance.
fn listed_order() -> Vec<(f32, usize)> {
    LISTED.iter().enumerate().map(|(i, at)| (f32::from(u8::try_from(i).unwrap()), *at)).collect()
}

/// A cut of the run 0..5 of the order ending at `end`, naming `list`, of
/// fingerprint `print`.
fn cut_of(end: u64, list: u64, print: u64) -> Vec<u8> {
    run_cut((0, 5), end, (list, print))
}

/// A cut of the run `start..bound` ending at `end`, naming `list`, of
/// fingerprint `print`.
fn run_cut((start, bound): (u64, u64), end: u64, (list, print): (u64, u64)) -> Vec<u8> {
    [start, bound, end, list, print].map(u64::to_be_bytes).concat()
}

/// The list at `end` of `LISTED`, the last of a part ending there.
fn list_at(end: u64) -> u64 {
    u64::try_from(LISTED[usize::try_from(end).unwrap().checked_sub(1).unwrap()]).unwrap()
}

/// A cut of the run 0..5 ending at `end` of `LISTED`, naming the list
/// there, of fingerprint 77.
fn cut_at(end: u64) -> Vec<u8> {
    cut_of(end, list_at(end), 77)
}

/// Verifies: [DESIGN] RULES.md D1580 (`part_lists`). Cuts at ends of the
/// order, naming the list there, of the copy's fingerprint, part their
/// run in order, the first part from the run's start and the last to its
/// bound, each with its first place in the order. None cut is no run.
#[test]
fn cuts_part_the_lists_probed_in_order() {
    let order = listed_order();
    let lists = |p: Option<(usize, &[(f32, usize)])>| p.map(|(at, l)| (at, l.iter().map(|(_, list)| *list).collect::<Vec<_>>()));
    let cuts = [cut_at(2), cut_at(4)];
    let parted = |at: &[Vec<u8>], n: usize| lists(part_lists(&order, (at, 77), n));
    assert_eq!(parted(&cuts, 0), Some((0, vec![7, 2])));
    assert_eq!(parted(&cuts, 1), Some((2, vec![9, 4])));
    assert_eq!(parted(&cuts, 2), Some((4, vec![0])));
    assert_eq!(parted(&[], 0), None, "no cut, no run");
    assert_eq!(parted(&[cut_at(5)], 1), Some((5, vec![])), "past the last list, none");
    let later = [run_cut((2, 4), 3, (list_at(3), 77)), run_cut((2, 4), 4, (list_at(4), 77))];
    assert_eq!(parted(&later, 0), Some((2, vec![9])), "a later round's first list");
    assert_eq!(parted(&later, 1), Some((3, vec![4])));
    assert_eq!(parted(&later, 2), Some((4, vec![])), "to its bound, none");
}

/// Verifies: [DESIGN] RULES.md D1580, D1584 (`part_lists`, MC/DC of a
/// cut refused). Each condition alone refuses a cut: another fingerprint,
/// another list at its end, an end not past the one before, repeated or
/// not ascending, an end at or before its run's start or past its bound,
/// and cuts of two runs. An end past the order or at its start, a run
/// past the order, a cut not of 40 bytes, and a part past the last are
/// refused.
#[test]
fn cuts_not_of_the_copys_order_are_refused() {
    let order = listed_order();
    let parted = |at: &[Vec<u8>], n: usize| part_lists(&order, (at, 77), n);
    assert_eq!(parted(&[cut_at(2), cut_at(4)], 3), None, "past the last part");
    assert_eq!(parted(&[cut_of(2, 2, 78)], 0), None, "another fingerprint");
    assert_eq!(parted(&[cut_at(2), cut_of(4, 4, 78)], 0), None, "another fingerprint, a later cut");
    assert_eq!(parted(&[cut_of(2, 9, 77)], 0), None, "another list at its end");
    assert_eq!(parted(&[cut_at(4), cut_at(2)], 0), None, "not ascending");
    assert_eq!(parted(&[cut_at(2), cut_at(2)], 0), None, "repeated");
    assert_eq!(parted(&[cut_of(6, 0, 77)], 0), None, "past the order");
    assert_eq!(parted(&[cut_of(0, 7, 77)], 0), None, "at its start");
    assert_eq!(parted(&[run_cut((2, 5), 2, (list_at(2), 77))], 0), None, "at its run's start");
    assert_eq!(parted(&[run_cut((0, 3), 4, (list_at(4), 77))], 0), None, "past its run's bound");
    assert_eq!(parted(&[cut_at(2), run_cut((0, 4), 3, (list_at(3), 77))], 0), None, "cuts of two runs");
    assert_eq!(parted(&[run_cut((0, 9), 2, (list_at(2), 77))], 1), None, "a run past the order");
    assert_eq!(parted(&[cut_at(2)[..32].to_vec()], 0), None, "not 40 bytes");
    assert_eq!(parted(&[[cut_at(2), vec![0]].concat()], 0), None, "past 40 bytes");
}

/// Verifies: [DESIGN] RULES.md D1580. A round's part of more than one list
/// is refused, as is a part past the last, so a part of a round is always
/// one list or, the last, none.
#[test]
fn a_round_part_is_one_list() {
    let dims = 8;
    let flat = clustered(3_000, dims, 20, 101);
    let (ivf, _) = pair(&flat, dims, None, true);
    let q = &flat[..dims];
    let within = ivf.part_cuts(q, (Wanted::Within(0.5, Reach::All), Some(6)), 2).unwrap().unwrap();
    assert_eq!(round(&ivf, q, (10, 6, 1), &within).first().cloned().flatten(), None, "a part of three lists");
    let cuts = ivf.part_cuts(q, (Wanted::Nearest(10), Some(6)), 2).unwrap().unwrap();
    let parts = round(&ivf, q, (10, 6, 1), &cuts);
    assert!(parts.iter().take(6).all(|p| p.as_ref().is_some_and(|r| r.list.is_some())), "a list each");
    assert_eq!(parts.last().cloned().flatten().map(|r| r.list), Some(None), "the last of none");
    let mut keep = taking(1);
    let past = ivf.round_part(q, 10, Search { probes: Some(6), filter: Some(&mut keep), ..Search::default() }, (&cuts, 7)).unwrap();
    assert_eq!(past, None, "past the last part");
}

/// Verifies: [DESIGN] RULES.md D1584. A copy that has not taken what its
/// primary trained, so holds other lists, declines every part the primary
/// cut, of a round or within a radius, and takes them once it has.
#[test]
fn a_copy_of_another_fingerprint_declines_the_parts() {
    let dims = 8;
    let flat = clustered(3_000, dims, 20, 107);
    let (ivf, copy) = pair(&flat, dims, None, true);
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let behind = Ivf::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    behind.follow(true);
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        behind.insert(v, row(i)).unwrap();
    }
    let q = &flat[..dims];
    let cuts = ivf.part_cuts(q, (Wanted::Nearest(10), Some(6)), 3).unwrap().unwrap();
    let within = ivf.part_cuts(q, (Wanted::Within(0.5, Reach::All), Some(6)), 3).unwrap().unwrap();
    assert!(round(&behind, q, (10, 6, 1), &cuts).iter().all(Option::is_none), "behind");
    assert!(parts(&behind, q, (0.5, 6), &within).iter().all(Option::is_none), "behind, within a radius");
    assert!(round(&copy, q, (10, 6, 1), &cuts).iter().all(Option::is_some), "caught up");
    behind.train_as(&ivf.trained().unwrap().1).unwrap();
    assert_eq!(round(&behind, q, (10, 6, 1), &cuts), round(&ivf, q, (10, 6, 1), &cuts));
    assert_eq!(parts(&behind, q, (0.5, 6), &within), parts(&ivf, q, (0.5, 6), &within));
}
