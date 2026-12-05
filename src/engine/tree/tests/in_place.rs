//! A stress test of reads that take inner nodes and leaves in place, from
//! the copies threads share, or through the walk of D955, while other
//! threads split and merge the nodes they read, in a pool small enough
//! that pages are evicted and read again under them (RULES.md D3705 to
//! D3707). Readers check keys that never change, and keys never written,
//! so what each read must find holds however the threads interleave
//! (RULES.md R-TEST-5).

use std::sync::Barrier;
use std::sync::atomic::AtomicBool;

use super::*;

/// Threads that only read.
const READERS: u64 = 8;
/// Threads that insert and delete.
const WRITERS: u64 = 4;
/// Keys that never change are the multiples of this below `SPAN`. Keys
/// one more than a multiple are never written. The writers' keys are the
/// rest.
const STRIDE: u64 = 4;
const SPAN: u64 = 24_000;
/// Rounds in which each writer inserts all of its keys, then deletes
/// them, so leaves split, then empty and are taken out.
const ROUNDS: u64 = 3;
/// \[DESIGN\] Frames of the pool, far fewer than the tree's pages at its
/// largest, so reads evict pages that other reads hold copies of. Every
/// thread holding the most frames it holds at once still leaves room.
const FRAMES: usize = 160;

/// An empty tree in a pool of `FRAMES` frames.
fn small(test: &str) -> (BLinkTree, Scratch) {
    let scratch = Scratch::new(&format!("unit-{test}"));
    let pager =
        Pager::create(&OsFileSystem, &scratch.path("tree"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(FRAMES, Box::new(Clock::new(FRAMES))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    (BLinkTree::create(pool, file).unwrap(), scratch)
}

/// The value of key `k`, which names it.
fn value_of(k: u64) -> Vec<u8> {
    let mut v = VALUE.to_vec();
    v.extend_from_slice(&k.to_be_bytes());
    v
}

/// Writer `w`'s keys: those of `SPAN` neither stable nor never written,
/// one in `WRITERS` of them.
fn writes(w: u64) -> impl Iterator<Item = u64> {
    (0..SPAN).filter(move |k| k.checked_rem(STRIDE).unwrap() > 1 && k.checked_div(STRIDE).unwrap().checked_rem(WRITERS).unwrap() == w)
}

/// Reader `r`'s checks, until `done`: each stable key by `get`, by a
/// probe and by `get_near` (D955), and each key never written absent.
fn read(tree: &BLinkTree, r: u64, done: &AtomicBool) -> u64 {
    let mut rounds = 0_u64;
    while !done.load(Ordering::Acquire) {
        for k in (r.saturating_mul(STRIDE)..SPAN).step_by(usize::try_from(STRIDE.checked_mul(7).unwrap()).unwrap()) {
            assert_eq!(tree.get(&key(k)).unwrap(), Some(value_of(k)), "reader {r}: key {k}");
            let mut near = Near::default();
            assert!(tree.get_near(&key(k), &mut near).unwrap(), "reader {r}: key {k} near");
            assert_eq!(near.bytes, value_of(k));
            let mut first = None;
            tree.first_from(&key(k), |found, _| {
                first = Some(found.to_vec());
                Ok(Visit::Stop)
            })
            .unwrap();
            assert_eq!(first, Some(key(k).to_vec()), "reader {r}: a probe from {k}");
            let never = k.checked_add(1).unwrap();
            assert_eq!(tree.get(&key(never)).unwrap(), None, "reader {r}: key {never} never written");
        }
        rounds = rounds.saturating_add(1);
    }
    rounds
}

/// Verifies: [DESIGN] RULES.md D3705, D3706, D3707, D502, D858, Lehman and
/// Yao §5-§6. Eight threads read keys that never change, each by key,
/// near and by a probe, and keys never written, while four insert and
/// delete the keys between them, so leaves split, empty and are taken out
/// under the readers, in a pool that evicts pages under them. Every read
/// finds each stable key with its value and no key never written, and the
/// tree ends holding the stable keys alone, having split and taken out
/// leaves.
#[test]
fn readers_in_place_beside_splits_merges_and_evictions_find_every_key() {
    let (tree, _scratch) = small("in-place-stress");
    for k in (0..SPAN).step_by(usize::try_from(STRIDE).unwrap()) {
        assert!(tree.insert(&key(k), &value_of(k)).unwrap());
    }
    let (done, start) = (AtomicBool::new(false), Barrier::new(usize::try_from(READERS.checked_add(WRITERS).unwrap()).unwrap()));
    let rounds: Vec<u64> = std::thread::scope(|s| {
        let readers: Vec<_> = (0..READERS)
            .map(|r| {
                let (tree, done, start) = (&tree, &done, &start);
                s.spawn(move || {
                    start.wait();
                    read(tree, r, done)
                })
            })
            .collect();
        let writers: Vec<_> = (0..WRITERS)
            .map(|w| {
                let (tree, start) = (&tree, &start);
                s.spawn(move || {
                    start.wait();
                    for _ in 0..ROUNDS {
                        writes(w).for_each(|k| assert!(tree.insert(&key(k), &value_of(k)).unwrap()));
                        writes(w).for_each(|k| assert_eq!(tree.delete(&key(k)).unwrap(), Some(value_of(k))));
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        done.store(true, Ordering::Release);
        readers.into_iter().map(|r| r.join().unwrap()).collect()
    });
    assert!(rounds.iter().all(|&n| n > 0), "every reader read: {rounds:?}");
    let want: Vec<Vec<u8>> = (0..SPAN).step_by(usize::try_from(STRIDE).unwrap()).map(|k| key(k).to_vec()).collect();
    assert_eq!(keys(&tree, Direction::Forward), want);
    let counts = tree.counts();
    assert!(counts.splits > 100 && counts.unlinked > 10, "{counts:?}");
    assert!(tree.pool.counts().evictions > 0, "pages evicted under the readers");
}
