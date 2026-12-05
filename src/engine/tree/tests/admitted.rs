//! Unit tests of which inner nodes a thread copies (RULES.md D3705,
//! `inner/admitted.rs`), of a read by key that reads the nodes it keeps no
//! copy of in place (D3707), and of copies whose bytes threads share
//! (D3706, `disk/buffer/copies.rs`).

use std::sync::Arc;

use super::*;

/// The keys of `tree`, filled with `1..=KEYS`.
const KEYS: u64 = 20_000;

/// The node at level 1 above key `k`'s leaf, by a descent of the calling
/// thread.
fn above_leaf(tree: &BLinkTree, k: u64) -> u64 {
    let op = tree.epochs.guard();
    tree.descend((op.within(), Target::Key(&key(k))), 1, &mut Path::default(), |_| Ok(())).unwrap().0.0
}

/// A tree of three levels, its keys `1..=KEYS`.
fn three_levels(test: &str) -> (BLinkTree, Scratch) {
    let (tree, scratch) = tree(test);
    fill(&tree, KEYS);
    assert_eq!(tree.height().unwrap(), 3, "three levels");
    (tree, scratch)
}

/// Verifies: [DESIGN] RULES.md D3705. A descent copies no inner node it
/// reads for the first time; a second descent that finds them at the
/// stamps the first left copies each, the root and the node above the
/// leaf. A node written between two reads is not copied at the second,
/// but is at the next that finds it unchanged. The MC/DC cases of
/// `admitted::again` are a ghost of the same page at the same stamp, at
/// another stamp, and none.
#[test]
fn an_inner_node_is_copied_at_its_second_read_unchanged() {
    let (tree, _scratch) = three_levels("admitted-second");
    let root = tree.root.load(Ordering::Acquire);
    std::thread::scope(|s| {
        s.spawn(|| {
            let parent = above_leaf(&tree, 7);
            assert!(inner::kept().is_empty(), "nothing copied at a first read");
            assert_eq!(above_leaf(&tree, 7), parent);
            let kept = inner::kept();
            assert!(kept.contains(&(tree.file, root)) && kept.contains(&(tree.file, parent)), "{kept:?}");
        });
    });
    std::thread::scope(|s| {
        s.spawn(|| {
            let page = (tree.file, root);
            let hash = BufferPool::page_hash(tree.file, root);
            let note = || {
                let got = inner::read(&tree.pool, page, None, false).unwrap();
                let parsed = got.node().unwrap().parsed();
                inner::noted(&tree.pool, &got, (tree.file, root, hash), parsed);
            };
            note();
            drop(tree.pool.write(tree.file, PageId(root)).unwrap());
            note();
            assert!(inner::kept().is_empty(), "written between the reads");
            note();
            assert_eq!(inner::kept(), vec![page], "unchanged since the last read");
        });
    });
}

/// Verifies: [DESIGN] RULES.md D3707, D955. A thread that keeps a copy of
/// the root and of no node below it finds each key's leaf by reading the
/// nodes below the root in place, the leaf a descent reaches, and copies
/// none of them at that first read; a second walk to the same leaves
/// copies the nodes it read in place.
#[test]
fn a_walk_reads_the_nodes_it_has_no_copy_of_in_place() {
    let (tree, _scratch) = three_levels("admitted-walk");
    let root = tree.root.load(Ordering::Acquire);
    let wanted = [1, KEYS / 2, KEYS];
    let leaves: Vec<u64> = wanted.iter().map(|&k| leaf_of(&tree, k).0).collect();
    let parents: Vec<u64> = wanted.iter().map(|&k| above_leaf(&tree, k)).collect();
    assert!(parents.windows(2).all(|w| w[0] != w[1]), "three nodes above the leaves");
    std::thread::scope(|s| {
        s.spawn(|| {
            {
                let got = inner::read(&tree.pool, (tree.file, root), None, false).unwrap();
                let parsed = got.node().unwrap().parsed();
                inner::keep(&tree.pool, &got, (tree.file, root), parsed);
            }
            let walk = || {
                let op = tree.epochs.guard();
                wanted.iter().map(|&k| tree.leaf_by_copies(op.within(), &key(k)).unwrap()).collect::<Vec<_>>()
            };
            assert_eq!(walk(), leaves.iter().map(|&l| Some(l)).collect::<Vec<_>>(), "the leaves a descent reaches");
            assert_eq!(inner::kept(), vec![(tree.file, root)], "none below the root copied at a first read");
            walk();
            let kept = inner::kept();
            assert!(parents.iter().all(|&p| kept.contains(&(tree.file, p))), "copied at the second: {kept:?}");
        });
    });
}

/// Verifies: [DESIGN] RULES.md D3706. Two threads that copy the root at
/// one stamp hold one buffer, and a thread that copies it after a write
/// holds another, of the bytes written.
#[test]
fn threads_copying_a_node_at_one_stamp_share_its_bytes() {
    let (tree, _scratch) = three_levels("admitted-shared");
    let root = tree.root.load(Ordering::Acquire);
    let copy = || {
        std::thread::scope(|s| {
            s.spawn(|| {
                above_leaf(&tree, 3);
                above_leaf(&tree, 3);
                let inner::Read::Copied(bytes, _) = inner::read(&tree.pool, (tree.file, root), None, true).unwrap() else {
                    panic!("the root copied")
                };
                Arc::clone(&bytes)
            })
            .join()
            .unwrap()
        })
    };
    let (first, second) = (copy(), copy());
    assert!(Arc::ptr_eq(&first, &second), "one buffer");
    drop(tree.pool.write(tree.file, PageId(root)).unwrap());
    let third = copy();
    assert!(!Arc::ptr_eq(&first, &third), "copied again after the write");
    assert_eq!(&third[..], &tree.pool.read(tree.file, root).unwrap()[..]);
}
