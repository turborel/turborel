//! Unit tests of the linear hash table (RULES.md R-TEST-1, R-TEST-2). They
//! check it against a model under a long run of inserts and removes, in a
//! pool far smaller than the table. They check growing and shrinking, the
//! order of a key's values, reopening, writers on many threads, and that
//! malformed pages are refused.

use std::collections::HashMap;
use std::path::Path;
use std::thread;

use super::*;
use crate::disk::buffer::Clock;
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// A pager file of 4 KiB pages in memory, in a pool of `frames` frames.
fn pool(frames: usize) -> (Arc<BufferPool>, FileId) {
    let pager =
        Pager::create(&MemoryFileSystem::new(), Path::new("/t"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(frames, Box::new(Clock::new(frames))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    (pool, file)
}

fn key(n: u64) -> Vec<u8> {
    format!("key-{n}").into_bytes()
}

/// A number from `state`, a step of a xorshift generator, so the run is
/// the same each time.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13_u32;
    *state ^= *state >> 7_u32;
    *state ^= *state << 17_u32;
    *state
}

/// Verifies: [DESIGN] `HashTable`. Under 20,000 random inserts and removes
/// of 500 keys, in a pool of 8 frames, so most of the table is in its file,
/// it holds what a model holds, each key's values in the order added. It
/// grows as it fills and shrinks back to one bucket as it empties.
#[test]
fn it_holds_what_a_model_holds() {
    let (pool, file) = pool(8);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    let mut model: HashMap<Vec<u8>, Vec<Vec<u8>>> = HashMap::new();
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut most = 0;
    for step in 0..20_000_u64 {
        let k = key(next(&mut state) % 500);
        let values = model.entry(k.clone()).or_default();
        if next(&mut state).is_multiple_of(3) && !values.is_empty() {
            let v = values.remove(0);
            assert!(table.remove(&k, &v).unwrap());
        } else {
            let v = step.to_le_bytes().repeat(4);
            table.insert(&k, &v).unwrap();
            values.push(v);
        }
        most = most.max(table.buckets());
    }
    for (k, values) in &model {
        assert_eq!(&table.get(k).unwrap(), values);
    }
    assert_eq!(table.len(), u64::try_from(model.values().map(Vec::len).sum::<usize>()).unwrap());
    assert_eq!(u64::try_from(Arc::clone(&table).scan().map(|b| b.unwrap().len()).sum::<usize>()).unwrap(), table.len());
    assert!(most > 8, "it grew: {most} buckets");
    for (k, values) in &model {
        for v in values {
            assert!(table.remove(k, v).unwrap());
        }
    }
    assert!(!table.remove(&key(1), b"none").unwrap());
    assert_eq!((table.len(), table.buckets()), (0, 1), "it shrank back");
}

/// Verifies: [DESIGN] `HashTable::open`. A table persisted and opened again
/// holds its entries, counts and shape. One of a page that is not a meta
/// page is refused (SQLCODE -916). An entry larger than a page is refused
/// (SQLCODE -910). Freeing it succeeds.
#[test]
fn it_reopens_and_frees() {
    let (pool, file) = pool(16);
    let table = HashTable::create(Arc::clone(&pool), file).unwrap();
    for n in 0..2_000 {
        table.insert(&key(n), &n.to_le_bytes()).unwrap();
    }
    table.persist().unwrap();
    let again = HashTable::open(Arc::clone(&pool), file, table.meta()).unwrap();
    assert_eq!((again.len(), again.buckets()), (table.len(), table.buckets()));
    assert_eq!(again.get(&key(1_234)).unwrap(), vec![1_234_u64.to_le_bytes().to_vec()]);
    let head = again.head(0).unwrap();
    assert_eq!(HashTable::open(Arc::clone(&pool), file, head).err().map(|e| e.code), Some(Code::Corrupt));
    let too_big = vec![0_u8; again.max_entry().saturating_add(1)];
    assert_eq!(again.insert(&too_big, b"").err().map(|e| e.code), Some(Code::Api));
    again.insert(&too_big[1..], b"").unwrap();
    again.free().unwrap();
}

/// Verifies: [DESIGN] `HashTable::remove` (RULES.md D2751). A remove from
/// a table not of rows holds each page of the chain it walks once, so
/// taking an entry from a bucket of one page, and missing one there, each
/// hold one page of the pool. A regression test, it fails without the fix,
/// where the walk read the page of the entry and then held it again for
/// writing, two holds a remove.
#[test]
fn a_remove_holds_each_page_once() {
    let (pool, file) = pool(16);
    let table = HashTable::create(Arc::clone(&pool), file).unwrap();
    for n in 0..3_u64 {
        table.insert(&key(n), &n.to_le_bytes()).unwrap();
    }
    assert_eq!(table.buckets(), 1);
    let held = |remove: &dyn Fn() -> bool| {
        let before = pool.counts();
        let removed = remove();
        let after = pool.counts();
        (removed, after.hits.saturating_add(after.misses).saturating_sub(before.hits.saturating_add(before.misses)))
    };
    assert_eq!(held(&|| table.remove(&key(1), &1_u64.to_le_bytes()).unwrap()), (true, 1), "an entry taken");
    assert_eq!(held(&|| table.remove(&key(1), &1_u64.to_le_bytes()).unwrap()), (false, 1), "an entry missed");
    assert_eq!(table.get(&key(2)).unwrap(), vec![2_u64.to_le_bytes().to_vec()]);
    assert_eq!(table.len(), 2);
}

/// Verifies: [DESIGN] `HashTable`, concurrency. Writers on eight threads,
/// each with its own keys, while the table splits under them, leave each
/// key with its values in order.
#[test]
fn writers_on_many_threads() {
    let (pool, file) = pool(64);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    let writers: Vec<_> = (0..8_u64)
        .map(|t| {
            let table = Arc::clone(&table);
            thread::spawn(move || {
                for n in 0..1_000_u64 {
                    table.insert(&key(t * 10_000 + n % 100), &n.to_le_bytes()).unwrap();
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    assert_eq!(table.len(), 8_000);
    for t in 0..8_u64 {
        let found = table.get(&key(t * 10_000 + 7)).unwrap();
        let wanted: Vec<Vec<u8>> = (0..1_000_u64).filter(|n| n % 100 == 7).map(|n| n.to_le_bytes().to_vec()).collect();
        assert_eq!(found, wanted);
    }
}

/// Verifies: [DESIGN] `HashTable`, readers lock nothing. Readers on four
/// threads, while writers on four more grow the table through hundreds of
/// splits and then shrink it, always find the keys inserted before they
/// began, each with its one value.
#[test]
fn readers_see_every_key_through_splits_and_merges() {
    let (pool, file) = pool(64);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    for n in 0..500_u64 {
        table.insert(&key(n), &n.to_le_bytes()).unwrap();
    }
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = (0..4_u64)
        .map(|t| {
            let (table, done) = (Arc::clone(&table), Arc::clone(&done));
            thread::spawn(move || {
                let mut reads = 0_u64;
                while !done.load(Ordering::Acquire) {
                    let n = (reads * 7 + t) % 500;
                    assert_eq!(table.get(&key(n)).unwrap(), vec![n.to_le_bytes().to_vec()], "key {n}");
                    reads += 1;
                }
                reads
            })
        })
        .collect();
    let writers: Vec<_> = (0..4_u64)
        .map(|t| {
            let table = Arc::clone(&table);
            thread::spawn(move || {
                let mine: Vec<u64> = (0..3_000_u64).map(|n| 1_000_000 + t * 10_000 + n).collect();
                for n in &mine {
                    table.insert(&key(*n), b"w").unwrap();
                }
                for n in &mine {
                    assert!(table.remove(&key(*n), b"w").unwrap());
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    done.store(true, Ordering::Release);
    for r in readers {
        assert!(r.join().unwrap() > 0);
    }
    assert_eq!(table.len(), 500);
}

/// Verifies: [DESIGN] `hash/bucket.rs`. A page cut short, or whose entry
/// runs past its end, is refused (SQLCODE -916).
#[test]
fn malformed_pages_are_refused() {
    assert_eq!(bucket::next(&[1_u8]).err().map(|e| e.code), Some(Code::Corrupt));
    let entry = (b"k".to_vec(), b"v".to_vec());
    let mut page = bucket::build(&[(fragment(hash(&entry.0)), &entry)], None).unwrap();
    page.truncate(page.len() - 1);
    assert_eq!(bucket::entries(&page).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] CONFORMANCE.md, Limits. The longest entry a hash
/// table holds is 8,104 bytes at 8 KiB pages and 65,448 at 64 KiB, with
/// the default XXH3-64 page checksums.
#[test]
fn the_longest_entry_is_as_documented() {
    for (page_size, most) in [(8_192_u32, 8_104_usize), (65_536, 65_448)] {
        let pager =
            Pager::create(&MemoryFileSystem::new(), Path::new("/t"), Arc::new(crate::hash::xxhash::Xxh3Hash), Pipeline::none(), page_size)
                .unwrap();
        let pool = Arc::new(BufferPool::new(16, Box::new(Clock::new(16))).unwrap());
        let file = pool.add_pager(Arc::new(pager));
        assert_eq!(HashTable::create(pool, file).unwrap().max_entry(), most);
    }
}

/// Verifies: [DESIGN] `HashTable::counted`. A table not persisted since it
/// last changed, as a checkpoint leaves it, opened with the counts taken
/// with its pages, counts the entries it holds. Removing them all leaves
/// it empty, shrunk back to one bucket.
#[test]
fn it_reopens_counting_what_it_holds() {
    let (pool, file) = pool(16);
    let table = HashTable::create(Arc::clone(&pool), file).unwrap();
    for n in 0..2_000_u64 {
        table.insert(&key(n), &n.to_le_bytes()).unwrap();
    }
    let again = HashTable::open(Arc::clone(&pool), file, table.meta()).unwrap().counted(table.counts());
    assert_eq!(again.counts(), table.counts());
    assert_eq!(again.len(), 2_000);
    for n in 0..2_000_u64 {
        assert!(again.remove(&key(n), &n.to_le_bytes()).unwrap());
    }
    assert_eq!((again.len(), again.buckets()), (0, 1));
}

/// Verifies: [DESIGN] `hash/scan.rs`. A scan reads a bucket at a time, and
/// while it lives the shape does not change. So every entry held
/// throughout is given once, though writers fill the table meanwhile. Once
/// it is dropped, the table grows again.
#[test]
fn a_scan_holds_the_shape_while_writers_go_on() {
    let (pool, file) = pool(64);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    for n in 0..200_u64 {
        table.insert(&key(n), b"held").unwrap();
    }
    let before = table.buckets();
    let mut scan = Arc::clone(&table).scan();
    let mut seen: Vec<Vec<u8>> = scan.next().unwrap().unwrap().into_iter().map(|(k, _)| k).collect();
    for n in 200..2_000_u64 {
        table.insert(&key(n), b"added").unwrap();
    }
    assert_eq!(table.buckets(), before, "no split while a scan lives");
    for bucket in scan {
        seen.extend(bucket.unwrap().into_iter().filter(|(_, v)| v.as_slice() == b"held").map(|(k, _)| k));
    }
    seen.sort_unstable();
    let mut held: Vec<Vec<u8>> = (0..200_u64).map(key).collect();
    held.sort_unstable();
    assert_eq!(seen, held, "each entry held throughout, once");
    for n in 2_000..2_200_u64 {
        table.insert(&key(n), b"added").unwrap();
    }
    assert!(table.buckets() > before, "it grows again once the scan is gone");
}

/// Verifies: [DESIGN] RULES.md D38, `HashTable::values`. A key's values,
/// across a chain of many more pages than the pool has frames, come back in
/// the order added, as `get` gives them, a page at a time. A key with none
/// gives none. The table's shape is held while they are read, so writers
/// meanwhile move none of them and every one is given once. The table
/// grows again once the read is done.
#[test]
fn a_keys_values_are_read_a_page_at_a_time() {
    let (pool, file) = pool(4);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    let values: Vec<Vec<u8>> = (0..2_000_u64).map(|n| n.to_le_bytes().repeat(8)).collect();
    for v in &values {
        table.insert(b"hot", v).unwrap();
    }
    table.insert(b"cold", b"one").unwrap();
    let read: Vec<Vec<u8>> = table.values(b"hot").collect::<Result<_>>().unwrap();
    assert_eq!(read, values);
    assert_eq!(table.get(b"hot").unwrap(), values);
    assert_eq!(table.values(b"none").count(), 0);
    let mut hot = table.values(b"hot");
    assert!(hot.next().unwrap().is_ok());
    let held = table.buckets();
    for n in 0..5_000_u64 {
        table.insert(&key(n), b"filler").unwrap();
    }
    assert_eq!(table.buckets(), held, "no split while it reads");
    let rest: Vec<Vec<u8>> = hot.collect::<Result<_>>().unwrap();
    assert_eq!(rest, values[1..], "each once, none moved");
    for n in 5_000..20_000_u64 {
        table.insert(&key(n), b"filler").unwrap();
        if table.buckets() > held {
            break;
        }
    }
    assert!(table.buckets() > held, "grown once it is done");
}

/// Verifies: [DESIGN] RULES.md D38, `hash/rewrite.rs`. The bucket of a key
/// of many more entries than the pool has frames splits and merges a page
/// at a time, as the table grows and shrinks around it, its entries kept
/// whole and in the order added, and those moved to the new bucket found
/// there.
#[test]
fn a_hot_keys_bucket_splits_and_merges_a_page_at_a_time() {
    let (pool, file) = pool(4);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    let values: Vec<Vec<u8>> = (0..2_000_u64).map(|n| n.to_le_bytes().to_vec()).collect();
    for v in &values {
        table.insert(b"hot", v).unwrap();
    }
    let small = table.buckets();
    for n in 0..24_000_u64 {
        table.insert(&key(n), b"filler").unwrap();
    }
    let peak = table.buckets();
    assert!(peak > small, "split");
    assert_eq!(table.get(b"hot").unwrap(), values, "whole, in order, through splits");
    assert!((0..24_000_u64).all(|n| table.get(&key(n)).unwrap() == [b"filler".to_vec()]), "moved, found");
    for n in 0..24_000_u64 {
        table.remove(&key(n), b"filler").unwrap();
    }
    assert!(table.buckets() < peak, "merged back");
    assert_eq!(table.get(b"hot").unwrap(), values, "whole, in order, through merges");
}

/// Verifies: [DESIGN] RULES.md D1572. A table's cuts ascend, are fewer
/// than the parts asked, and its parts between them, read by
/// `scan_part`, hold each entry once, whatever the table's level and split
/// pointer, of a table grown and one grown further. A range of one
/// reversed hash reads its bucket alone.
#[test]
fn parts_by_reversed_hash_hold_each_entry_once() {
    for count in [0_u32, 1, 900, 5_000] {
        let (pool, file) = pool(64);
        let table = Arc::new(HashTable::create(pool, file).unwrap());
        for n in 0..count {
            table.insert(&n.to_be_bytes(), &[1]).unwrap();
        }
        let cuts = table.cuts(7);
        assert!(cuts.windows(2).all(|p| p[0] < p[1]) && cuts.len() < 7, "{count}: {cuts:?}");
        let bounds: Vec<(u64, u64)> = std::iter::once(0)
            .chain(cuts.iter().map(|c| c.wrapping_add(1)))
            .zip(cuts.iter().copied().chain(std::iter::once(u64::MAX)))
            .collect();
        let mut seen: Vec<Vec<u8>> = Vec::new();
        for (from, to) in bounds {
            for bucket in Arc::clone(&table).scan_part((from, to)) {
                for (r, k, _) in bucket.unwrap() {
                    assert!((from..=to).contains(&r) && r == reversed_of(&k));
                    seen.push(k);
                }
            }
        }
        seen.sort();
        let mut all: Vec<Vec<u8>> = (0..count).map(|n| n.to_be_bytes().to_vec()).collect();
        all.sort();
        assert_eq!(seen, all, "{count}: each entry once");
    }
    let (pool, file) = pool(8);
    let table = Arc::new(HashTable::create(pool, file).unwrap());
    table.insert(b"k", &[1]).unwrap();
    let r = reversed_of(b"k");
    assert_eq!(Arc::clone(&table).scan_part((r, r)).map(|b| b.unwrap().len()).sum::<usize>(), 1);
    assert_eq!(Arc::clone(&table).scan_part((r.wrapping_add(1), r)).count(), 0, "an empty range reads nothing");
}
