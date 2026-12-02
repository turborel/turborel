//! The overflow tree of duplicated rectangles (RULES.md D2752). Rows of
//! one rectangle past the threshold move to it and back, scans and look
//! ups find each once, and a look up compares as many entries however many
//! rows share the rectangle.

use super::*;
use crate::index::VISITED;

/// The rectangle many rows share.
pub(super) fn shared() -> Bounds {
    Bounds::new([100.0_f64, 100.0_f64], [110.0_f64, 120.0_f64]).unwrap()
}

/// The entries of the tree's leaves that stand for overflow rows.
pub(super) fn markers(tree: &RTree) -> Vec<super::super::node::Entry> {
    let mut walk = super::super::scan::Walk::new(tree.clone(), None);
    let mut found = Vec::new();
    while let Some((_, node)) = walk.leaf().unwrap() {
        found.extend(node.entries.iter().filter(|e| e.overflowed()).copied());
    }
    found
}

/// The ordinary entries of `bounds` in the tree's leaves.
fn ordinary(tree: &RTree, bounds: Bounds) -> usize {
    let mut walk = super::super::scan::Walk::new(tree.clone(), None);
    let mut count = 0;
    while let Some((_, node)) = walk.leaf().unwrap() {
        count += node.entries.iter().filter(|e| e.bounds == bounds && !e.overflowed()).count();
    }
    count
}

/// Rows `rows` of the shared rectangle, beside 2,000 points.
pub(super) fn with_shared(rows: std::ops::Range<u64>) -> RTree {
    let tree = tree();
    fill(&tree, 0..2_000);
    for row in rows {
        tree.insert(shared(), 10_000 + row).unwrap();
    }
    tree
}

/// The entries counted on this thread while `f` runs.
fn compared(f: impl FnOnce()) -> u64 {
    VISITED.with(|v| v.set(0));
    f();
    VISITED.with(std::cell::Cell::get)
}

/// Verifies: [DESIGN] D2752. Rows of one rectangle past the threshold go
/// to the overflow tree, one entry standing for them, and no more than the
/// threshold of ordinary entries stays beside it. A scan of every entry and
/// one of a window give each row once, and each row is held, an absent
/// one not.
#[test]
fn rows_past_the_threshold_go_to_the_overflow_tree() {
    let tree = with_shared(0..500);
    let found = markers(&tree);
    assert_eq!(found.len(), 1, "one entry stands for the rows");
    assert!(ordinary(&tree, shared()) <= tree.overflow_threshold());
    assert_eq!(found[0].rows() + u64::try_from(ordinary(&tree, shared())).unwrap(), 500);
    let all: Vec<u64> = (0..2_000).chain(10_000..10_500).collect();
    assert_eq!(ids(&tree, None), all);
    assert_eq!(ids(&tree, Some(shared())).iter().filter(|&&r| r >= 10_000).count(), 500);
    assert!((10_000..10_500).all(|row| tree.holds(shared(), row).unwrap()));
    assert!(!tree.holds(shared(), 10_500).unwrap());
    assert!(!tree.holds(point(7), 8).unwrap() && tree.holds(point(7), 7).unwrap());
    assert!(tree.broken().unwrap().is_empty());
}

/// Verifies: [DESIGN] D2752. A row of the overflow tree counts its
/// references as an ordinary entry does. A second reference keeps it
/// through one remove, the last takes it out, and an absent row's remove
/// does nothing.
#[test]
fn overflow_rows_count_references_and_remove() {
    let tree = with_shared(0..300);
    tree.insert(shared(), 10_150).unwrap();
    tree.remove(shared(), 10_150).unwrap();
    assert!(tree.holds(shared(), 10_150).unwrap());
    tree.remove(shared(), 10_150).unwrap();
    assert!(!tree.holds(shared(), 10_150).unwrap());
    tree.remove(shared(), 99_999).unwrap();
    for row in 10_000..10_100 {
        tree.remove(shared(), row).unwrap();
    }
    let rows: Vec<u64> = ids(&tree, Some(shared())).into_iter().filter(|&r| r >= 10_000).collect();
    let expected: Vec<u64> = (10_100..10_300).filter(|&r| r != 10_150).collect();
    assert_eq!(rows, expected);
    assert!(tree.broken().unwrap().is_empty());
}

/// Verifies: [DESIGN] D2752. Removes that leave the rows and ordinary
/// entries at more than half the threshold keep the overflow tree; at half
/// or less the rows come back as ordinary entries, and once no scan can
/// read them they are dropped from the overflow tree. Then inserts past the
/// threshold move them again. Each step keeps every row once.
#[test]
fn rows_collapse_back_at_half_the_threshold() {
    let tree = with_shared(0..200);
    let half = u64::try_from(tree.overflow_threshold() / 2).unwrap();
    for row in 0..200 - half - 1 {
        tree.remove(shared(), 10_000 + row).unwrap();
    }
    assert_eq!(markers(&tree).len(), 1, "above half the threshold the rows stay");
    tree.remove(shared(), 10_000 + 200 - half - 1).unwrap();
    assert!(markers(&tree).is_empty(), "at half the threshold the rows come back");
    let left: Vec<u64> = (10_000 + 200 - half..10_200).collect();
    assert_eq!(ids(&tree, Some(shared())).into_iter().filter(|&r| r >= 10_000).collect::<Vec<_>>(), left);
    for n in 0..3 {
        // Each remove moves the epoch on once no operation of the last is left.
        tree.remove(point(n), u64::from(n)).unwrap();
    }
    let overflow = tree.overflow().unwrap().unwrap();
    let keys = overflow.scan(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, crate::engine::tree::Direction::Forward).count();
    assert_eq!(keys, 1, "only the generation counter is left");
    for row in 200..400 {
        tree.insert(shared(), 10_000 + row).unwrap();
    }
    assert_eq!(markers(&tree).len(), 1);
    assert!(tree.broken().unwrap().is_empty());
    assert_eq!(ids(&tree, Some(shared())).into_iter().filter(|&r| r >= 10_000).count(), usize::try_from(half).unwrap() + 200);
}

/// Verifies: [DESIGN] D2752. A scan that read the entry standing for the
/// rows before they collapse still gives each of them once, as their rows
/// stay in the overflow tree until it ends.
#[test]
fn a_scan_across_a_collapse_gives_each_row_once() {
    let tree = tree();
    for row in 0..100 {
        tree.insert(shared(), row).unwrap();
    }
    let mut scan = tree.scan(Some(shared()));
    let first = scan.next().unwrap().unwrap().1;
    for row in 0..95 {
        tree.remove(shared(), row).unwrap();
    }
    assert!(markers(&tree).is_empty());
    let mut rows: Vec<u64> = std::iter::once(first).chain(scan.map(|e| e.unwrap().1)).filter(|&r| r >= 95).collect();
    rows.dedup();
    assert_eq!(rows, (95..100).collect::<Vec<_>>());
}

/// Verifies: [DESIGN] D2752, D1497. A look up and a remove of one row of
/// a rectangle compare at most the threshold and two more of its entries,
/// the same of 40 rows and of 4,000. A rectangle of one row compares one.
#[test]
fn a_look_up_compares_as_many_entries_however_many_rows_share_it() {
    for rows in [40_u64, 4_000] {
        let tree = with_shared(0..rows);
        let bound = u64::try_from(tree.overflow_threshold()).unwrap() + 2;
        let held = compared(|| assert!(tree.holds(shared(), 10_000 + rows / 2).unwrap()));
        assert!(held > 0 && held <= bound, "{held} entries compared over {rows} rows");
        let removed = compared(|| tree.remove(shared(), 10_000 + rows / 2).unwrap());
        assert!(removed > 0 && removed <= bound, "{removed} entries compared to remove over {rows} rows");
    }
    let tree = with_shared(0..0);
    assert_eq!(compared(|| assert!(tree.holds(point(5), 5).unwrap())), 1);
}

/// Verifies: [DESIGN] D2752, D1497. A checkpointed tree reopens, finding
/// its overflow tree by its meta page only once an entry standing for
/// rows is read, and answers as before. A meta page of the format without
/// an overflow tree's field opens as one with none.
#[test]
fn a_reopened_tree_finds_its_overflow_tree() {
    let tree = with_shared(0..300);
    tree.inner.pool.sync(tree.inner.file, Durability::Full).unwrap();
    let reopened = RTree::open(Arc::clone(&tree.inner.pool), tree.inner.file, tree.meta()).unwrap();
    assert!(crate::sync::lock_builtin(&reopened.inner.overflow).is_none(), "an open reads no overflow tree");
    assert_eq!(ids(&reopened, None), ids(&tree, None));
    assert!(crate::sync::lock_builtin(&reopened.inner.overflow).is_some());
    assert!(reopened.holds(shared(), 10_299).unwrap());
    drop(reopened);
    let plain = super::tree();
    fill(&plain, 0..10);
    let mut page = plain.inner.pool.read(plain.inner.file, plain.meta().0).unwrap().to_vec();
    page.truncate(page.len() - 8);
    *plain.inner.pool.write(plain.inner.file, plain.meta()).unwrap() = page;
    let reopened = RTree::open(Arc::clone(&plain.inner.pool), plain.inner.file, plain.meta()).unwrap();
    assert_eq!(ids(&reopened, None), (0..10).collect::<Vec<_>>());
    assert!(reopened.overflow().unwrap().is_none());
}

/// Verifies: [DESIGN] D2752, D139. Leaves emptied and merged around an
/// entry standing for overflow rows carry it with them, and a discarded
/// tree frees its overflow tree's pages with its own.
#[test]
fn reclamation_keeps_overflow_rows_and_discard_frees_them() {
    let tree = with_shared(0..400);
    for n in 0..2_000 {
        tree.remove(point(n), u64::from(n)).unwrap();
    }
    assert!(tree.reclaimed().0 > 0);
    assert_eq!(ids(&tree, None), (10_000..10_400).collect::<Vec<_>>());
    assert!(tree.broken().unwrap().is_empty());
    tree.free().unwrap();
    assert_eq!(tree.inner.pool.pages_in_use(tree.inner.file).unwrap(), 0);
}

/// Verifies: [DESIGN] D2752. Writers of one rectangle on eight threads
/// move its rows to the overflow tree and back without losing or doubling
/// one, as each change holds the rectangle's stripe lock.
#[test]
fn concurrent_writers_of_one_rectangle_keep_every_row() {
    let tree = tree();
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0_u64..8)
            .map(|thread| {
                let tree = &tree;
                std::thread::Builder::new()
                    .name(format!("rtree-overflow-{thread}"))
                    .spawn_scoped(scope, move || {
                        for n in 0..300 {
                            tree.insert(shared(), thread * 1_000 + n).unwrap();
                            if n % 3 == 0 {
                                tree.remove(shared(), thread * 1_000 + n).unwrap();
                            }
                        }
                    })
                    .unwrap()
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    });
    let expected: Vec<u64> = (0_u64..8).flat_map(|t| (0..300).filter(|n| n % 3 != 0).map(move |n| t * 1_000 + n)).collect();
    assert_eq!(ids(&tree, None), expected);
    assert!(tree.broken().unwrap().is_empty());
}
