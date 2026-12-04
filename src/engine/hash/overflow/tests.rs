//! Unit tests of a key's entries kept in a tree once they outgrow a page
//! (RULES.md D2751, R-TEST-1, R-TEST-2). They hold that the key moves to
//! its tree and back with a margin, that every reader and the scans give
//! the tree's entries, that splits, merges and a reopen keep them, that
//! freeing frees the tree, that a look up or remove compares as many
//! entries however many rows share the key, and that readers on other
//! threads find every row while the key moves.

use std::path::Path;
use std::thread;

use super::*;
use crate::disk::buffer::{BufferPool, Clock, FileId};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::error::Code;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// A pager file of 4 KiB pages in memory, in a pool of `frames` frames.
fn pool(frames: usize) -> (Arc<BufferPool>, FileId) {
    let pager =
        Pager::create(&MemoryFileSystem::new(), Path::new("/t"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(frames, Box::new(Clock::new(frames))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    (pool, file)
}

const HOT: &[u8] = b"hot";

fn row(n: u64) -> Vec<u8> {
    n.to_be_bytes().to_vec()
}

fn other(n: u64) -> Vec<u8> {
    format!("key-{n}").into_bytes()
}

/// A table of rows of `rows` rows of `HOT`, 1 to `rows`, among three rows
/// each of 200 other keys.
fn filled(pool: &Arc<BufferPool>, file: FileId, rows: u64) -> HashTable {
    let table = HashTable::create(Arc::clone(pool), file).unwrap().of_rows();
    for n in 1..=rows {
        table.insert(HOT, &row(n)).unwrap();
        if n <= 600 {
            table.insert(&other(n % 200), &row(n)).unwrap();
        }
    }
    table
}

/// The markers of trees in every bucket of `table`.
fn markers(table: &HashTable) -> usize {
    (0..table.buckets())
        .map(|b| table.chain(table.head(b).unwrap()).unwrap().1.iter().filter(|(_, (_, v))| table.marked(v).is_some()).count())
        .sum()
}

/// The rows of `HOT` in `table`, sorted.
fn hot_rows(table: &HashTable) -> Vec<Vec<u8>> {
    let mut found = table.get(HOT).unwrap();
    found.sort();
    found
}

/// Verifies: [DESIGN] RULES.md D2751. A key of 2,000 rows keeps them in a
/// tree its bucket names, one marker, and is found whole by `get`, by
/// `values` and by `contains`, which finds no row it lacks, nor a marker.
/// The count of entries counts the tree's.
#[test]
fn a_hot_key_moves_to_its_tree() {
    let (pool, file) = pool(32);
    let table = Arc::new(filled(&pool, file, 2_000));
    assert_eq!(markers(&table), 1, "the key is in a tree");
    assert_eq!(hot_rows(&table), (1..=2_000).map(row).collect::<Vec<_>>());
    assert_eq!(table.values(HOT).count(), 2_000);
    assert!(table.contains(HOT, &row(1)).unwrap().0 && table.contains(HOT, &row(2_000)).unwrap().0);
    assert!(!table.contains(HOT, &row(2_001)).unwrap().0);
    assert!(!table.contains(HOT, &[0_u8; MARKER]).unwrap().0, "a marker is no row");
    assert_eq!(table.len(), 2_600);
}

/// Verifies: [DESIGN] RULES.md D2751. Removes from a key of 2,000 rows in
/// a tree leave the tree until the key holds fewer rows than half a page
/// holds, and then its rows go back to its chain and the tree goes.
/// Inserts after that, short of a page, leave it in its chain, so a key on
/// the edge does not move back and forth. The count of entries holds.
#[test]
fn a_hot_key_moves_back_below_half_a_page() {
    let (pool, file) = pool(32);
    let table = filled(&pool, file, 2_000);
    let fewest = table.fewest(HOT);
    for n in 1..=2_000 - fewest {
        assert!(table.remove(HOT, &row(n)).unwrap(), "row {n}");
    }
    assert_eq!(markers(&table), 1, "the key keeps its tree at {fewest} rows");
    assert!(table.remove(HOT, &row(2_000 - fewest + 1)).unwrap());
    assert_eq!(markers(&table), 0, "below half a page the key is back in its chain");
    assert_eq!(hot_rows(&table), (2_002 - fewest..=2_000).map(row).collect::<Vec<_>>());
    for n in 3_000..3_000 + fewest {
        table.insert(HOT, &row(n)).unwrap();
    }
    assert_eq!(markers(&table), 0, "a key short of a page stays in its chain");
    assert_eq!(table.len(), 600 + 2 * fewest - 1);
    assert!(!table.remove(HOT, &row(1)).unwrap(), "a row removed is gone");
}

/// Verifies: [DESIGN] RULES.md D2751, `hash/scan.rs`. A scan gives every
/// entry of a key's tree in its bucket, as many as the table counts, and
/// `keys` gives the key once for each of its rows. A pair added twice to a
/// key in a tree is two entries, and a remove takes back one, and of a pair
/// added 2,001 times, 1,000 removes leave 1,001.
#[test]
fn scans_and_keys_give_a_trees_entries() {
    let (pool, file) = pool(32);
    let table = Arc::new(filled(&pool, file, 2_000));
    table.insert(HOT, &row(5)).unwrap();
    let scanned: Vec<(Vec<u8>, Vec<u8>)> = Arc::clone(&table).scan().flat_map(Result::unwrap).collect();
    assert_eq!(u64::try_from(scanned.len()).unwrap(), table.len());
    assert_eq!(scanned.iter().filter(|(k, _)| k == HOT).count(), 2_001);
    assert_eq!(table.keys().filter(|k| k.as_ref().unwrap() == HOT).count(), 2_001);
    assert_eq!(table.get(HOT).unwrap().iter().filter(|v| **v == row(5)).count(), 2, "a pair added twice");
    for _ in 0..2_000_u32 {
        table.insert(HOT, &row(7)).unwrap();
    }
    assert_eq!(table.values(HOT).filter(|v| *v.as_ref().unwrap() == row(7)).count(), 2_001, "counted in the tree");
    for _ in 0..1_000_u32 {
        assert!(table.remove(HOT, &row(7)).unwrap());
    }
    assert_eq!(table.values(HOT).filter(|v| *v.as_ref().unwrap() == row(7)).count(), 1_001, "taken from the tree one at a time");
    assert!(table.remove(HOT, &row(5)).unwrap());
    assert_eq!(table.get(HOT).unwrap().iter().filter(|v| **v == row(5)).count(), 1);
}

/// Verifies: [DESIGN] RULES.md D2751, `hash/rewrite.rs`. Splits that the
/// inserts of 3,000 other keys make, and the merges their removes make,
/// move a key's marker with its bucket, and the key keeps its tree and
/// every row. The tree's entries fill no bucket, so the key alone does not
/// grow the table.
#[test]
fn splits_and_merges_keep_a_key_in_its_tree() {
    let (pool, file) = pool(32);
    let table = filled(&pool, file, 5_000);
    let before = table.buckets();
    assert!(before <= 8, "a key in a tree splits no buckets: {before}");
    for n in 1_000..4_000 {
        table.insert(&other(n), &row(n)).unwrap();
    }
    let grown = table.buckets();
    assert!(grown > 2 * before, "it grew: {grown} buckets");
    assert_eq!((markers(&table), hot_rows(&table).len()), (1, 5_000));
    for n in 1_000..4_000 {
        assert!(table.remove(&other(n), &row(n)).unwrap());
    }
    assert!(table.buckets() < grown, "it shrank: {} buckets", table.buckets());
    assert_eq!(hot_rows(&table), (1..=5_000).map(row).collect::<Vec<_>>());
    assert_eq!(markers(&table), 1);
}

/// Verifies: [DESIGN] RULES.md D2751, D1497. A table opened again reads no
/// tree as it opens, and finds a key's tree from its bucket as the key is
/// first asked for. Freeing it frees the tree's pages with the rest, so
/// the file holds as many pages in use as before the table was made.
#[test]
fn a_reopened_table_finds_a_tree_from_its_bucket() {
    let pager = Arc::new(
        Pager::create(&MemoryFileSystem::new(), Path::new("/t"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap(),
    );
    let pool = Arc::new(BufferPool::new(32, Box::new(Clock::new(32))).unwrap());
    let file = pool.add_pager(Arc::clone(&pager));
    let in_use = || pager.page_count().saturating_sub(pager.free_pages());
    let before = in_use();
    let table = filled(&pool, file, 3_000);
    table.persist().unwrap();
    let again = HashTable::open(Arc::clone(&pool), file, table.meta()).unwrap().of_rows();
    drop(table);
    assert!(lock_builtin(&again.trees).is_empty(), "an open reads no tree");
    assert_eq!(again.len(), 3_600);
    assert!(again.contains(HOT, &row(1)).unwrap().0);
    assert_eq!(lock_builtin(&again.trees).len(), 1);
    assert!(in_use() > before.saturating_add(16), "the table and its tree take pages");
    again.free().unwrap();
    assert_eq!(in_use(), before, "every page of the table and its tree is freed");
}

/// The entries `contains` and `remove` compare for `HOT` in a table of
/// `rows` rows of it.
fn compared(rows: u64) -> (usize, usize, usize) {
    let (pool, file) = pool(64);
    let table = filled(&pool, file, rows);
    let (held, found) = table.contains(HOT, &row(rows)).unwrap();
    let (none, missed) = table.contains(HOT, &row(rows.saturating_add(1))).unwrap();
    let (removed, taken) = table.remove_counted(HOT, &row(rows >> 1_u32)).unwrap();
    assert!(held && !none && removed);
    (found, missed, taken)
}

/// Verifies: [DESIGN] RULES.md D2751. Whether a key of 20,000 rows has a
/// row, or lacks one, and the remove of one, compare no more of its
/// entries than two pages hold and one of its tree, as for a key of 2,000.
/// Regression test (R-TEST-7). A look up and a remove compared every entry
/// of the key's chain, as many as its rows.
#[test]
fn a_look_up_and_a_remove_compare_as_many_however_many_rows_share_a_key() {
    let page = 4_096_usize.div_euclid(bucket::size(HOT, &row(0)));
    let (few, many) = (compared(2_000), compared(20_000));
    for n in [few.0, few.1, few.2, many.0, many.1, many.2] {
        assert!(n <= 2 * page + 1, "{n} entries compared, {few:?} of 2,000 rows and {many:?} of 20,000");
    }
}

/// Verifies: [DESIGN] RULES.md D2900, D2751. Whether a chain may hold a
/// key past a page is told from its slots. A chain of 1,000 keys of a row
/// each, made several pages long as its shape is held, may not, and holds
/// no key `heavy` finds. A chain of one key of 300 entries over two pages,
/// neither holding a page of them, may, and `heavy` finds the key.
/// Regression test (R-TEST-7). Each page an insert added to a chain read
/// and copied every entry of it, and counted each key, to find none past
/// a page.
#[test]
fn a_chain_tells_from_its_slots_whether_a_key_outgrew_a_page() {
    let (pool, file) = pool(64);
    let light = HashTable::create(Arc::clone(&pool), file).unwrap().of_rows();
    light.hold_shape();
    for n in 0..1_000 {
        light.insert(&other(n), &row(n)).unwrap();
    }
    let head = light.head(0).unwrap();
    let pages = light.chain(head).unwrap().0;
    assert!(pages.len() > 2 && light.buckets() == 1, "{} pages in {} buckets", pages.len(), light.buckets());
    assert!(!light.may_outgrow(head).unwrap(), "no key of a row passes a page");
    assert!(light.heavy(&pages, None).unwrap().is_empty());
    let plain = HashTable::create(pool, file).unwrap();
    plain.hold_shape();
    for n in 0..300_u64 {
        plain.insert(HOT, &n.to_le_bytes()).unwrap();
    }
    let hot_head = plain.head(0).unwrap();
    let hot_pages = plain.chain(hot_head).unwrap().0;
    assert_eq!(hot_pages.len(), 2, "the key's entries over two pages");
    assert!(plain.may_outgrow(hot_head).unwrap(), "a key over two pages may pass one");
    assert_eq!(plain.heavy(&hot_pages, None).unwrap().len(), 1);
}

/// Verifies: [DESIGN] RULES.md D2751. A table not of rows, a spill area's,
/// keeps a key of many entries in its chain, in the order added, and a
/// value of a marker's length is a value there. A table of rows refuses a
/// value that is not a row's (SQLCODE -910).
#[test]
fn only_a_table_of_rows_keeps_trees() {
    let (pool, file) = pool(32);
    let plain = HashTable::create(Arc::clone(&pool), file).unwrap();
    let values: Vec<Vec<u8>> = (0..2_000_u64).map(|n| n.to_le_bytes()[..MARKER].to_vec()).collect();
    for v in &values {
        plain.insert(HOT, v).unwrap();
    }
    assert_eq!(markers(&plain), 0);
    assert_eq!(plain.get(HOT).unwrap(), values);
    let rows = HashTable::create(pool, file).unwrap().of_rows();
    assert_eq!(rows.insert(HOT, &[1_u8; MARKER]).err().map(|e| e.code), Some(Code::Api));
    assert!(!rows.remove(HOT, &[1_u8; MARKER]).unwrap());
}

/// Verifies: [DESIGN] RULES.md D2751, readers lock nothing. Readers on
/// three threads, by `get`, `contains` and `values`, find each of 50 rows
/// of a key that stay, while a writer adds and removes 3,000 more of it,
/// so the key moves to its tree and back again and again. A remove after
/// them moves it back for the last time.
#[test]
fn readers_find_every_row_while_a_key_moves() {
    let (pool, file) = pool(64);
    let table = Arc::new(HashTable::create(pool, file).unwrap().of_rows());
    for n in 0..50 {
        table.insert(HOT, &row(n)).unwrap();
    }
    thread::scope(|s| {
        let writer = s.spawn(|| {
            for round in 0..3_u64 {
                for n in 1_000..4_000 {
                    table.insert(HOT, &row(n + round)).unwrap();
                }
                for n in 1_000..4_000 {
                    assert!(table.remove(HOT, &row(n + round)).unwrap());
                }
            }
        });
        let readers: Vec<_> = (0..3_u64)
            .map(|r| {
                let table = Arc::clone(&table);
                s.spawn(move || {
                    for step in 0..300_u64 {
                        let wanted = row(step % 50);
                        let found = match r {
                            0 => table.get(HOT).unwrap().contains(&wanted),
                            1 => table.contains(HOT, &wanted).unwrap().0,
                            _ => table.values(HOT).any(|v| v.unwrap() == wanted),
                        };
                        assert!(found, "reader {r} lost row {}", step % 50);
                    }
                })
            })
            .collect();
        writer.join().unwrap();
        for reader in readers {
            reader.join().unwrap();
        }
    });
    table.insert(HOT, &row(9_999)).unwrap();
    assert!(table.remove(HOT, &row(9_999)).unwrap());
    assert_eq!((table.len(), markers(&table)), (50, 0));
}
