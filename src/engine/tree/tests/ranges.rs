//! Unit tests of ranges of keys loaded apart, on many threads, and joined
//! into one tree (RULES.md D1568, `load.rs`).

use std::thread;

use super::*;

/// The entries of keys `from..to`, each even, in order.
fn entries(from: u64, to: u64) -> Vec<Result<(Vec<u8>, Vec<u8>)>> {
    (from..to).map(|i| Ok((key(i.saturating_mul(2)).to_vec(), VALUE.to_vec()))).collect()
}

/// Every entry of `tree`, scanned forward and back, checking the two agree.
fn every(tree: &BLinkTree) -> Vec<(Vec<u8>, Vec<u8>)> {
    let forward: Vec<(Vec<u8>, Vec<u8>)> = tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward).map(Result::unwrap).collect();
    let mut back: Vec<(Vec<u8>, Vec<u8>)> =
        tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Backward).map(Result::unwrap).collect();
    back.reverse();
    assert_eq!(forward, back, "its leaves link alike both ways");
    forward
}

/// Verifies: [DESIGN] RULES.md D1568. Ranges of keys loaded apart, on four
/// threads at once, some empty and one of one entry, and joined, make a
/// tree holding every entry once in order, found by a lookup, with leaves
/// linked both ways, which takes inserts after. One range is the tree one
/// load makes.
#[test]
fn ranges_loaded_apart_and_joined_hold_every_entry_in_order() {
    let (one, _a) = tree("ranges-one");
    one.load(&mut entries(1, 6_000).into_iter()).unwrap();
    let (joined, _b) = tree("ranges-joined");
    let cuts = [(1, 1), (1, 1_500), (1_500, 1_501), (1_501, 1_501), (1_501, 4_000), (4_000, 6_000), (6_000, 6_000)];
    let shared = &joined;
    let made: Vec<Leaves> = thread::scope(|s| {
        let handles: Vec<_> =
            cuts.iter().map(|&(from, to)| s.spawn(move || shared.load_range(&mut entries(from, to).into_iter()).unwrap())).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    joined.join(made).unwrap();
    assert_eq!(every(&joined), every(&one));
    assert!(joined.height().unwrap() > 1);
    assert_eq!(joined.get(&key(3_002)).unwrap().as_deref(), Some(&VALUE[..]), "a key at a range's start");
    assert_eq!(joined.get(&key(2_998)).unwrap().as_deref(), Some(&VALUE[..]), "a key at a range's end");
    assert!(joined.insert(&key(3_001), &VALUE).unwrap(), "an insert between two ranges");
    assert_eq!(every(&joined).len(), 6_000);
    let (alone, _c) = tree("ranges-alone");
    let only = alone.load_range(&mut entries(1, 6_000).into_iter()).unwrap();
    alone.join(vec![only]).unwrap();
    assert_eq!(every(&alone), every(&one));
    assert_eq!(alone.height().unwrap(), one.height().unwrap(), "one range is one load");
}

/// Verifies: [DESIGN] RULES.md D1568. Ranges whose keys overlap are
/// refused as entries out of order, none at all leave the tree empty, and a
/// tree not empty is loaded no range.
#[test]
fn ranges_out_of_order_or_into_a_full_tree_are_refused() {
    let (crossed, _a) = tree("ranges-crossed");
    let (low, high) =
        (crossed.load_range(&mut entries(10, 20).into_iter()).unwrap(), crossed.load_range(&mut entries(1, 15).into_iter()).unwrap());
    assert_eq!(crossed.join(vec![low, high]).err().map(|e| e.code), Some(Code::Api));
    let (empty, _b) = tree("ranges-none");
    let none = [empty.load_range(&mut std::iter::empty()).unwrap(), empty.load_range(&mut std::iter::empty()).unwrap()];
    empty.join(none.into_iter().collect()).unwrap();
    assert_eq!(empty.height().unwrap(), 1);
    assert_eq!(every(&empty), Vec::<(Vec<u8>, Vec<u8>)>::new());
    let (full, _c) = tree("ranges-full");
    full.load(&mut entries(1, 10).into_iter()).unwrap();
    assert_eq!(full.load_range(&mut entries(20, 30).into_iter()).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(full.join(Vec::new()).err().map(|e| e.code), Some(Code::Api));
}
