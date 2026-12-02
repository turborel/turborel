//! Unit tests of leaves taken out after the deletes that left them empty
//! or sparse, not by each delete (RULES.md D814, D1497, `held.rs`). Deletes
//! with the taking out held back take out no leaf and free no page, and
//! the leaves taken out after, and the pages freed, are the same whether
//! the deletes ran on one thread or on many.

use super::*;

/// The keys of 1..=`KEYS` deleted, every key below 2,401 but each third,
/// so leaves empty and others are left sparse.
fn gone(k: u64) -> bool {
    k <= 2_400 && !k.is_multiple_of(3)
}

const KEYS: u64 = 3_000;

/// What deleting the keys `gone` chooses on `threads` threads, the taking
/// out held back, then taking the held leaves out on as many, leaves: the
/// tree, the leaves taken out while held, and the pages in use before the
/// deletes, after them, and once the held leaves are taken out.
fn deleted(test: &str, threads: u64) -> (BLinkTree, Scratch, u64, [u64; 3]) {
    let (tree, scratch) = tree(test);
    fill(&tree, KEYS);
    let before = tree.pool.pages_in_use(tree.file).unwrap();
    tree.hold_taking_out();
    std::thread::scope(|scope| {
        for t in 0..threads {
            let tree = &tree;
            scope.spawn(move || {
                for k in (1..=KEYS).rev().filter(|&k| gone(k) && k.checked_rem(threads) == Some(t)) {
                    assert!(tree.delete(&key(k)).unwrap().is_some(), "key {k}");
                }
            });
        }
    });
    let held = tree.counts().unlinked;
    let after = tree.pool.pages_in_use(tree.file).unwrap();
    tree.take_out_held(usize::try_from(threads).unwrap()).unwrap();
    let out = tree.pool.pages_in_use(tree.file).unwrap();
    (tree, scratch, held, [before, after, out])
}

/// Verifies: [DESIGN] RULES.md D814, D1497. Deletes that empty leaves and
/// leave others sparse, with the taking out held back, take out no leaf
/// and free no page. Once the held leaves are taken out, leaves are taken
/// out, pages are freed, and the tree holds every key kept, in order.
#[test]
fn held_deletes_take_out_no_leaf_until_the_held_are_taken_out() {
    let (tree, _scratch, held, [before, after, out]) = deleted("held-one", 1);
    assert_eq!(held, 0, "no leaf taken out while held");
    assert_eq!(after, before, "no page freed while held");
    assert!(tree.counts().unlinked > 0, "leaves taken out after");
    assert!(out < after, "pages freed after: {out} of {after}");
    let kept: Vec<Vec<u8>> = (1..=KEYS).filter(|&k| !gone(k)).map(|k| key(k).to_vec()).collect();
    assert_eq!(keys(&tree, Direction::Forward), kept);
    assert!(tree.delete(&key(2_999)).unwrap().is_some(), "deletes go on as before");
}

/// Verifies: [DESIGN] RULES.md D1497. The same deletes made on eight
/// threads at once, the taking out held back, and the held leaves taken
/// out on eight, leave the tree as one thread does: the same leaves taken
/// out and merged, the same pages in use, and each key kept in the same
/// leaf.
#[test]
fn leaves_taken_out_after_deletes_on_threads_are_those_of_one_thread() {
    let (one, _one_scratch, _, one_pages) = deleted("held-alone", 1);
    let (many, _many_scratch, held, many_pages) = deleted("held-threads", 8);
    assert_eq!(held, 0, "no leaf taken out while held");
    assert_eq!(many_pages, one_pages, "pages in use before, after and once taken out");
    let (a, b) = (one.counts(), many.counts());
    assert_eq!((a.unlinked, a.merged), (b.unlinked, b.merged), "leaves taken out, and merged");
    for k in (1..=KEYS).filter(|&k| !gone(k)) {
        assert_eq!(leaf_of(&one, k), leaf_of(&many, k), "the leaf of key {k}");
    }
}
