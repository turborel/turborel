//! Unit tests of a hash table's directory read a segment at a time as its
//! buckets are first used (RULES.md D1497, R-TEST-1), over a table of more
//! buckets than two segments hold.

use std::path::Path;
use std::sync::Arc;
use std::thread;

use super::super::{HashTable, SEGMENT};
use crate::disk::buffer::{BufferPool, Clock, FileId};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// Keys written, so the table splits past two segments of buckets.
const KEYS: u64 = 240_000;

fn key(n: u64) -> Vec<u8> {
    format!("key-{n}").into_bytes()
}

/// A table of `KEYS` keys, each its number for value, persisted, and the
/// table opened again of its pages.
fn reopened() -> (HashTable, HashTable) {
    let pager =
        Pager::create(&MemoryFileSystem::new(), Path::new("/t"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(4096, Box::new(Clock::new(4096))).unwrap());
    let file: FileId = pool.add_pager(Arc::new(pager));
    let table = HashTable::create(Arc::clone(&pool), file).unwrap();
    for n in 0..KEYS {
        table.insert(&key(n), &n.to_le_bytes()).unwrap();
    }
    table.persist().unwrap();
    assert!(table.buckets() > u64::try_from(SEGMENT.checked_mul(2).unwrap()).unwrap(), "past two segments");
    let again = HashTable::open(pool, file, table.meta()).unwrap();
    (table, again)
}

/// The segments of `table` read so far.
fn read(table: &HashTable) -> usize {
    table.heads.iter().filter(|s| s.get().is_some()).count()
}

/// Verifies: [DESIGN] RULES.md D1497. A hash table opened reads none of
/// its directory, though it knows its shape and counts. A key looked up
/// reads its bucket's segment alone, and finds its value. A scan of every
/// bucket reads the rest, and finds every entry.
#[test]
fn a_table_opened_reads_its_directory_a_segment_at_a_time() {
    let (table, again) = reopened();
    assert_eq!((read(&again), again.len(), again.buckets()), (0, table.len(), table.buckets()), "none read");
    assert_eq!(again.get(&key(77)).unwrap(), vec![77_u64.to_le_bytes().to_vec()]);
    assert_eq!(read(&again), 1, "the segment of its bucket");
    let scanned: usize = Arc::new(again).scan().map(|b| b.unwrap().len()).sum();
    assert_eq!(u64::try_from(scanned).unwrap(), KEYS);
}

/// Verifies: [DESIGN] RULES.md D1497. Buckets split and merged before
/// their segments are read keep every entry. Each change of a bucket's
/// first page reads its segment first, so no first page read from the
/// directory is lost.
#[test]
fn a_bucket_split_or_merged_before_its_segment_is_read_keeps_its_entries() {
    let (_, again) = reopened();
    for n in KEYS..KEYS.checked_mul(2).unwrap() {
        again.insert(&key(n), &n.to_le_bytes()).unwrap();
    }
    for n in (0..KEYS).step_by(2) {
        assert!(again.remove(&key(n), &n.to_le_bytes()).unwrap());
    }
    for n in (1..KEYS.checked_mul(2).unwrap()).step_by(7) {
        let kept = n >= KEYS || !n.is_multiple_of(2);
        assert_eq!(again.get(&key(n)).unwrap().is_empty(), !kept, "key {n}");
    }
    assert_eq!(again.len(), 360_000, "the half of the first removed, the second added");
}

/// Verifies: [DESIGN] RULES.md D1497. Lookups and inserts that race to the
/// segments of a table just opened read each segment to the same first
/// pages, and every key is found after.
#[test]
fn racing_first_uses_read_each_segment_to_the_same_heads() {
    const RACERS: u64 = 6;
    let (_, again) = reopened();
    thread::scope(|s| {
        for r in 0..RACERS {
            let again = &again;
            s.spawn(move || {
                for n in (r..KEYS).step_by(997) {
                    assert_eq!(again.get(&key(n)).unwrap().len(), 1, "key {n}");
                    let fresh = KEYS.checked_add(n).unwrap();
                    again.insert(&key(fresh), &fresh.to_le_bytes()).unwrap();
                }
            });
        }
    });
    for n in (0..KEYS).step_by(997) {
        assert_eq!(again.get(&key(n)).unwrap().len(), 1);
    }
}

/// Verifies: [DESIGN] RULES.md D1497. A bucket's first page set before its
/// segment is read reads the segment first, so the other buckets of the
/// segment keep their first pages as the directory holds them.
#[test]
fn a_first_page_set_before_its_segment_is_read_keeps_the_segments_others() {
    let (table, again) = reopened();
    let last = again.buckets().checked_sub(1).unwrap();
    let before = last.checked_sub(1).unwrap();
    again.set_head(last, table.head(last).unwrap()).unwrap();
    assert_eq!(again.head(before).unwrap(), table.head(before).unwrap(), "read from the directory, not taken as none");
}
