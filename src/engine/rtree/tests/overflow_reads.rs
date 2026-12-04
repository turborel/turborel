//! Reads of the overflow tree beside the R-link tree's own entries
//! (RULES.md D2752). Nearest-neighbour order, intersection joins and
//! packed loads give a duplicated rectangle's rows as they give ordinary
//! entries.

use super::super::node::Entry;
use super::overflow::{markers, shared, with_shared};
use super::*;
use crate::spill::testing::{Held, areas};
use crate::spill::{Area, WorkAreas};

/// Work areas of a budget of `bytes`, with a work area small enough to
/// spill.
fn work(bytes: usize) -> (Arc<WorkAreas>, Area) {
    (areas(Some(Arc::new(Held { broken: false })), bytes), Area::new(8_192, 1_024))
}

/// Verifies: [DESIGN] D2752. Nearest neighbours give the overflow rows
/// of a rectangle at its distance in row-id order, mixed with its ordinary
/// entries and the other rectangles' as an exhaustive sort orders them, and
/// the first k stop with no more read.
#[test]
fn nearest_neighbours_order_overflow_rows_by_row_id() {
    let tree = with_shared(0..300);
    let budget = MemoryBudget::new(usize::MAX);
    for query in [point(5), shared(), Bounds::point([105.0_f64, 300.0_f64]).unwrap()] {
        let mut expected: Vec<(f64, u64)> = (0..2_000).map(|i| (query.distance(point(i)), u64::from(i))).collect();
        expected.extend((10_000..10_300).map(|row| (query.distance(shared()), row)));
        expected.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let found: Vec<(f64, u64)> = tree.nearest(query, &budget).unwrap().map(|e| e.map(|(d, _, row)| (d, row)).unwrap()).collect();
        assert_eq!(found, expected);
        let first: Vec<u64> = tree.nearest(query, &budget).unwrap().take(50).map(|e| e.unwrap().2).collect();
        assert_eq!(first, expected[..50].iter().map(|e| e.1).collect::<Vec<_>>());
    }
}

/// Verifies: [DESIGN] D2752. An intersection join pairs each overflow row
/// of a rectangle with each entry of the other tree it meets, its overflow
/// rows too, once each, as the Cartesian product of their scans does.
#[test]
fn a_join_pairs_every_overflow_row() {
    let left = with_shared(0..200);
    let right = tree();
    for row in 0..150 {
        right.insert(shared(), 50_000_u64.saturating_add(row)).unwrap();
    }
    right.insert(Bounds::new([0.0_f64, 0.0_f64], [105.0_f64, 105.0_f64]).unwrap(), 60_000).unwrap();
    assert_eq!(markers(&left).len(), 1);
    assert_eq!(markers(&right).len(), 1);
    let mut joined: Vec<(u64, u64)> =
        left.join(&right, &MemoryBudget::new(usize::MAX)).unwrap().map(|e| e.map(|(a, b)| (a.1, b.1)).unwrap()).collect();
    joined.sort_unstable();
    let a: Vec<(Bounds, u64)> = left.scan(None).map(Result::unwrap).collect();
    let b: Vec<(Bounds, u64)> = right.scan(None).map(Result::unwrap).collect();
    let mut expected: Vec<(u64, u64)> =
        a.iter().flat_map(|&(x, l)| b.iter().filter(move |&&(y, _)| x.intersects(y)).map(move |&(_, r)| (l, r))).collect();
    expected.sort_unstable();
    assert!(expected.len() >= 30_200);
    assert_eq!(joined, expected);
}

/// Verifies: [DESIGN] D2752, D139. A packed load, held in memory or
/// spilled, makes a rectangle of more rows than the threshold one entry
/// standing for them, beside a run at the threshold kept ordinary, and
/// answers as an inserted tree does.
#[test]
fn a_packed_load_makes_long_runs_overflow_rows() {
    let near = Bounds::new([300.0_f64, 300.0_f64], [301.0_f64, 301.0_f64]).unwrap();
    for budget in [usize::MAX, 204_800_usize] {
        let tree = tree();
        let threshold = u64::try_from(tree.overflow_threshold()).unwrap();
        let mut entries = (0..4_000_u32)
            .map(|i| Ok((point(i), u64::from(i))))
            .chain((0..900).map(|row| Ok((shared(), 10_000_u64.saturating_add(row)))))
            .chain((0..threshold).map(|row| Ok((near, 20_000_u64.saturating_add(row)))));
        let (areas, area) = work(budget);
        tree.load(&mut entries, (&areas, area)).unwrap();
        assert_eq!(markers(&tree).len(), 1, "budget {budget}");
        assert_eq!(markers(&tree)[0].rows(), 900);
        let expected: Vec<u64> = (0..4_000).chain(10_000..10_900).chain(20_000..20_000_u64.saturating_add(threshold)).collect();
        assert_eq!(ids(&tree, None), expected);
        assert!(tree.holds(shared(), 10_899).unwrap() && tree.holds(near, 20_000).unwrap());
        assert_eq!(tree.broken().unwrap(), Vec::<String>::new());
    }
}

/// Verifies: [DESIGN] D2752, D139. A load into a tree whose rectangle has
/// overflow rows moves them into the packed tree, which shares the
/// overflow tree, and the old generation is dropped once no scan can read
/// it. A scan begun before the load still gives the old rows once.
#[test]
fn a_load_over_overflow_rows_keeps_them() {
    let tree = with_shared(0..400);
    let mut scan = tree.scan(Some(shared()));
    let first = scan.next().unwrap().unwrap().1;
    let old = markers(&tree)[0].id;
    let mut entries = (0..300).map(|row| Ok((shared(), 30_000_u64.saturating_add(row))));
    let (areas, area) = work(usize::MAX);
    tree.load(&mut entries, (&areas, area)).unwrap();
    let mut before: Vec<u64> =
        std::iter::once(first).chain(scan.map(|e| e.unwrap().1)).filter(|&r| (10_000..10_400).contains(&r)).collect();
    before.sort_unstable();
    assert_eq!(before, (10_000..10_400).collect::<Vec<_>>());
    let rows: Vec<u64> = ids(&tree, Some(shared())).into_iter().filter(|&r| r >= 10_000).collect();
    assert_eq!(rows, (10_000..10_400).chain(30_000..30_300).collect::<Vec<_>>());
    assert_eq!(markers(&tree).len(), 1);
    assert_ne!(markers(&tree)[0].id, old);
    assert_eq!(tree.broken().unwrap(), Vec::<String>::new());
    for n in 0..3 {
        tree.remove(point(n), u64::from(n)).unwrap();
    }
    let gone = Entry { bounds: shared(), id: old, value: 0 };
    assert_eq!(tree.overflow_rows(&gone).unwrap().count(), 0, "the old generation is dropped");
}

/// Verifies: [DESIGN] D2752. Estimates count an entry standing for
/// overflow rows as its rows, with no read of them.
#[test]
fn estimates_count_overflow_rows() {
    let tree = with_shared(0..600);
    let estimated = tree.estimated_matches(shared()).unwrap();
    // Counted as one row, the entry would leave the estimate near the
    // threshold of ordinary entries beside it.
    assert!(estimated >= 300, "{estimated}");
}

/// Verifies: [DESIGN] D2890, D2752. The rows of a generation of more rows
/// than a leaf holds are read in turns, each from the row after the last,
/// and give every row once in row order, the last row id too, and none of
/// another rectangle or generation, as a scan of the rectangle does.
#[test]
fn overflow_rows_are_read_in_turns_each_once() {
    let tree = with_shared(0..0);
    let turn = u64::try_from(tree.inner.capacity).unwrap();
    let mut expected: Vec<u64> = (10_000..10_000_u64.saturating_add(turn.saturating_mul(3).saturating_add(5))).collect();
    expected.extend([u64::MAX.saturating_sub(1), u64::MAX]);
    for &row in &expected {
        tree.insert(shared(), row).unwrap();
    }
    let beside = Bounds::new([100.0_f64, 100.0_f64], [110.0_f64, 121.0_f64]).unwrap();
    for row in 0..turn.saturating_mul(2) {
        tree.insert(beside, 90_000_u64.saturating_add(row)).unwrap();
    }
    let markers = markers(&tree);
    assert_eq!(markers.len(), 2, "one entry stands for each rectangle's rows");
    let mut found = Vec::new();
    for marker in markers.iter().filter(|m| m.bounds.upper()[1].to_bits() == shared().upper()[1].to_bits()) {
        let rows: Vec<u64> = tree.overflow_rows(marker).unwrap().map(|r| r.unwrap().0).collect();
        assert!(rows.windows(2).all(|w| w[0] < w[1]), "in row order, each once");
        assert_eq!(u64::try_from(rows.len()).unwrap(), marker.rows());
        found.extend(rows);
    }
    let ordinary: Vec<u64> = ids(&tree, Some(shared())).into_iter().filter(|r| expected.contains(r) && !found.contains(r)).collect();
    found.extend(ordinary);
    found.sort_unstable();
    assert_eq!(found, expected);
    assert!(found.len() > tree.inner.capacity.saturating_mul(3), "more than three turns");
}

/// Verifies: [DESIGN] D2894, D2752. A scan of a tree none of whose leaves
/// holds an entry standing for overflow rows reads every leaf by the loop
/// that looks for none, the whole tree and a window alike, and a scan of
/// a tree holding one reads its leaf by the loop that gives every one of
/// its rows.
#[test]
fn only_a_leaf_holding_overflow_rows_is_read_for_them() {
    let plain = tree();
    fill(&plain, 0..2_000);
    let window = Bounds::new([100.0_f64, 100.0_f64], [400.0_f64, 400.0_f64]).unwrap();
    let before = scan::overflowing_leaves();
    assert_eq!(plain.scan(None).count(), 2_000);
    let expected = (0..2_000).filter(|&i| window.intersects(point(i))).count();
    assert_eq!(plain.scan(Some(window)).map(Result::unwrap).count(), expected);
    assert_eq!(scan::overflowing_leaves(), before, "no leaf of the plain tree is read for overflow rows");
    let duplicated = with_shared(0..300);
    assert_eq!(markers(&duplicated).len(), 1);
    let rows: Vec<u64> = duplicated.scan(Some(shared())).map(|e| e.unwrap().1).filter(|&row| row >= 10_000).collect();
    assert_eq!(rows.len(), 300);
    assert!(scan::overflowing_leaves() > before, "the leaf holding the overflow rows is read for them");
}

/// Verifies: [DESIGN] D2896, D2752. Of two rectangles each standing for
/// overflow rows, nearest neighbours give each rectangle's rows with its
/// own rectangle, in the order an exhaustive sort gives, as each item of
/// the search names its rectangle and generation by their place beside
/// the queue.
#[test]
fn nearest_neighbours_keep_each_rectangles_overflow_rows_apart() {
    let other = Bounds::new([300.0_f64, 300.0_f64], [305.0_f64, 310.0_f64]).unwrap();
    let tree = with_shared(0..300);
    for row in 0..300_u64 {
        tree.insert(other, 20_000_u64.saturating_add(row)).unwrap();
    }
    assert_eq!(markers(&tree).len(), 2);
    let budget = MemoryBudget::new(usize::MAX);
    let query = Bounds::point([200.0_f64, 205.0_f64]).unwrap();
    let mut expected: Vec<(f64, u64, Bounds)> = (0..2_000).map(|i| (query.distance(point(i)), u64::from(i), point(i))).collect();
    expected.extend((10_000..10_300).map(|row| (query.distance(shared()), row, shared())));
    expected.extend((20_000..20_300).map(|row| (query.distance(other), row, other)));
    expected.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let found: Vec<(f64, u64, Bounds)> = tree.nearest(query, &budget).unwrap().map(|e| e.map(|(d, b, row)| (d, row, b)).unwrap()).collect();
    assert_eq!(found.len(), expected.len());
    assert!(
        found.iter().zip(&expected).all(|(f, e)| f.1 == e.1 && f.2 == e.2 && f.0.total_cmp(&e.0).is_eq()),
        "each row with its rectangle"
    );
}
