//! Tests of an IVF search cut into parts of the lists it probes (RULES.md
//! D1580). The parts' rows, merged by distance and then row, are the
//! serial search's; a part declines what the serial search would widen
//! past; a copy holding the rows in other orders, cut where the first was
//! cut, finds the same rows in each part.

use super::*;
use crate::engine::ivf::parts::{Wanted, part_lists};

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

/// Each part of `ivf`'s search for `wanted` near `q`, probing `probes`,
/// cut at `cuts`; none for a part declined.
fn parts(ivf: &Ivf, q: &[f32], (wanted, probes): (Wanted, usize), cuts: &[Vec<u8>]) -> Vec<Option<Vec<(f32, u64)>>> {
    (0..=cuts.len()).map(|n| ivf.part(q, wanted, Search { probes: Some(probes), ..Search::default() }, (cuts, n)).unwrap()).collect()
}

/// The rows of `parts`, merged by distance and then row, the first `k`.
fn merged(parts: &[Option<Vec<(f32, u64)>>], k: usize) -> Vec<(f32, u64)> {
    let mut all: Vec<(f32, u64)> = parts.iter().flatten().flatten().copied().collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    all.truncate(k);
    all
}

/// Verifies: [DESIGN] RULES.md D1580, D1579, D1570. The ten nearest and
/// every row within a radius, cut into two to five parts of the lists
/// probed at cuts that ascend as their bytes do, merged by distance and
/// then row, are the serial search's rows at its distances. A copy given
/// the rows last first, cut at the first's cuts, finds the same rows in
/// each part. Asked more rows than its lists probed hold, the parts merge
/// to fewer than asked, where the serial search widens, so the whole is
/// read serially.
#[test]
fn the_parts_merged_are_the_serial_search() {
    let dims = 16;
    let flat = clustered(4_000, dims, 30, 83);
    let (ivf, copy) = pair(&flat, dims, None, true);
    let probes = 8;
    for n in 0..12 {
        let q = flat.chunks_exact(dims).step_by(211).nth(n).unwrap();
        let serial = ivf.nearest(q, 10, Search { probes: Some(probes), ..Search::default() }).unwrap();
        let ranged = serial.last().map_or(0.0, |(d, _)| *d);
        let within = ivf.range(q, ranged, Search { probes: Some(probes), ..Search::default() }).unwrap();
        for most in 2..=5 {
            let cuts = ivf.part_cuts(q, (Wanted::Nearest(10), Some(probes)), most).unwrap().unwrap();
            assert_eq!(cuts.len(), most.checked_sub(1).unwrap(), "query {n}, {most} parts");
            assert!(cuts.windows(2).all(|pair| pair[0] < pair[1]), "the cuts ascend, query {n}");
            let here = parts(&ivf, q, (Wanted::Nearest(10), probes), &cuts);
            assert_eq!(merged(&here, 10), serial, "query {n}, {most} parts");
            assert_eq!(here, parts(&copy, q, (Wanted::Nearest(10), probes), &cuts), "the copy's parts, query {n}");
            let inside = parts(&ivf, q, (Wanted::Within(ranged), probes), &cuts);
            assert_eq!(merged(&inside, usize::MAX), within, "within a radius, query {n}");
        }
    }
    let q = &flat[..dims];
    let cuts = ivf.part_cuts(q, (Wanted::Nearest(4_000), Some(2)), 2).unwrap().unwrap();
    let wide = merged(&parts(&ivf, q, (Wanted::Nearest(4_000), 2), &cuts), 4_000);
    assert!(wide.len() < 4_000, "fewer than asked: {}", wide.len());
    assert_eq!(ivf.nearest(q, 4_000, Search { probes: Some(2), ..Search::default() }).unwrap().len(), 4_000, "the serial search widens");
}

/// Verifies: [DESIGN] RULES.md D1580. A part of the ten nearest whose
/// filter refuses an entry of its lists, half of each cluster's rows,
/// declines, as the serial search widens past its lists then. One whose
/// filter takes every entry is the unfiltered part. A search within a
/// radius is cut whatever its filter refuses, its rows those of the
/// filtered serial search.
#[test]
fn a_part_declines_what_the_serial_search_widens_past() {
    let dims = 8;
    let flat = clustered(3_000, dims, 20, 89);
    let (ivf, _) = pair(&flat, dims, None, true);
    let q = &flat[..dims];
    let cuts = ivf.part_cuts(q, (Wanted::Nearest(10), Some(6)), 3).unwrap().unwrap();
    let filtered = |wanted: Wanted, n: usize, share: u64| {
        let mut keep = move |r: u64| r.checked_div(20).is_some_and(|c| c.is_multiple_of(share));
        ivf.part(q, wanted, Search { probes: Some(6), filter: Some(&mut keep), ..Search::default() }, (&cuts, n)).unwrap()
    };
    let all = parts(&ivf, q, (Wanted::Nearest(10), 6), &cuts);
    for (n, part) in all.iter().enumerate() {
        assert_eq!(filtered(Wanted::Nearest(10), n, 2), None, "part {n} declines");
        assert_eq!(&filtered(Wanted::Nearest(10), n, 1), part, "part {n} of a filter taking all");
    }
    let mut keep = |r: u64| r.checked_div(20).is_some_and(|c| c.is_multiple_of(2));
    let serial = ivf.range(q, 0.5, Search { probes: Some(6), filter: Some(&mut keep), ..Search::default() }).unwrap();
    let inside: Vec<_> = (0..3).map(|n| filtered(Wanted::Within(0.5), n, 2)).collect();
    assert!(inside.iter().all(Option::is_some));
    assert_eq!(merged(&inside, usize::MAX), serial);
}

/// Verifies: [DESIGN] RULES.md D1580, the boundaries of cutting. One part
/// asked, one list probed, and an untrained index of one list are not
/// cut. A quantized index re-ranking is not cut for the nearest, but is
/// within a radius, and is cut for the nearest once it does not re-rank.
#[test]
fn a_search_is_cut_only_into_two_parts_or_more() {
    let dims = 8;
    let flat = clustered(3_000, dims, 20, 97);
    let (ivf, _) = pair(&flat, dims, None, true);
    let q = &flat[..dims];
    let near = Wanted::Nearest(10);
    assert_eq!(ivf.part_cuts(q, (near, Some(6)), 1).unwrap(), None, "one part");
    assert_eq!(ivf.part_cuts(q, (near, Some(1)), 4).unwrap(), None, "one list probed");
    assert_eq!(ivf.part_cuts(q, (near, Some(3)), 8).unwrap().map(|c| c.len()), Some(2), "a part a list");
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let small = Ivf::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    small.insert(q, 1).unwrap();
    assert_eq!(small.part_cuts(q, (near, None), 4).unwrap(), None, "untrained");
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let (coded, _) = pair(&flat, dims, Some(&sq8), true);
    assert_eq!(coded.part_cuts(q, (near, Some(6)), 3).unwrap(), None, "re-ranked");
    assert!(coded.part_cuts(q, (Wanted::Within(0.5), Some(6)), 3).unwrap().is_some(), "within a radius");
    let (plain, _) = pair(&flat, dims, Some(&sq8), false);
    let cuts = plain.part_cuts(q, (near, Some(6)), 3).unwrap().unwrap();
    let serial = plain.nearest(q, 10, Search { probes: Some(6), ..Search::default() }).unwrap();
    assert_eq!(merged(&parts(&plain, q, (near, 6), &cuts), 10), serial, "coded, not re-ranked");
}

/// The lists probed in order, of lists 7, 2, 9, 4 and 0.
const LISTED: [usize; 5] = [7, 2, 9, 4, 0];

/// The order of `LISTED`, each at its place as its distance.
fn listed_order() -> Vec<(f32, usize)> {
    LISTED.iter().enumerate().map(|(i, at)| (f32::from(u8::try_from(i).unwrap()), *at)).collect()
}

/// A cut ending at `end` of the order, naming `list`, of fingerprint `print`.
fn cut_of(end: u64, list: u64, print: u64) -> Vec<u8> {
    [end.to_be_bytes(), list.to_be_bytes(), print.to_be_bytes()].concat()
}

/// A cut ending at `end` of `LISTED`, naming the list there, of
/// fingerprint 77.
fn cut_at(end: u64) -> Vec<u8> {
    cut_of(end, u64::try_from(LISTED[usize::try_from(end).unwrap().checked_sub(1).unwrap()]).unwrap(), 77)
}

/// Verifies: [DESIGN] RULES.md D1580 (`part_lists`). Cuts at ends of the
/// order, naming the list there, of the copy's fingerprint, part it in
/// order, the last part to its end, and none cut is the whole order.
#[test]
fn cuts_part_the_lists_probed_in_order() {
    let order = listed_order();
    let lists = |p: Option<&[(f32, usize)]>| p.map(|l| l.iter().map(|(_, at)| *at).collect::<Vec<_>>());
    let cuts = [cut_at(2), cut_at(4)];
    let parted = |at: &[Vec<u8>], n: usize| lists(part_lists(&order, (at, 77), n));
    assert_eq!(parted(&cuts, 0), Some(vec![7, 2]));
    assert_eq!(parted(&cuts, 1), Some(vec![9, 4]));
    assert_eq!(parted(&cuts, 2), Some(vec![0]));
    assert_eq!(parted(&[], 0), Some(vec![7, 2, 9, 4, 0]), "uncut");
    assert_eq!(parted(&[cut_at(5)], 1), Some(vec![]), "past the last list, none");
}

/// Verifies: [DESIGN] RULES.md D1580, D1584 (`part_lists`, MC/DC of a
/// cut refused). Each condition alone refuses a cut: another fingerprint,
/// another list at its end, an end not past the one before, repeated or
/// not ascending. An end past the order or at its start, a cut not of 24
/// bytes, and a part past the last are refused.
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
    assert_eq!(parted(&[cut_at(2)[..16].to_vec()], 0), None, "not 24 bytes");
    assert_eq!(parted(&[[cut_at(2), vec![0]].concat()], 0), None, "past 24 bytes");
}

/// Verifies: [DESIGN] RULES.md D1584. A copy that has not taken what its
/// primary trained, so holds other lists, declines every part the primary
/// cut, and takes them once it has.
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
    assert!(parts(&behind, q, (Wanted::Nearest(10), 6), &cuts).iter().all(Option::is_none), "behind");
    assert!(parts(&copy, q, (Wanted::Nearest(10), 6), &cuts).iter().all(Option::is_some), "caught up");
    behind.train_as(&ivf.trained().unwrap().1).unwrap();
    assert_eq!(parts(&behind, q, (Wanted::Nearest(10), 6), &cuts), parts(&ivf, q, (Wanted::Nearest(10), 6), &cuts));
}
