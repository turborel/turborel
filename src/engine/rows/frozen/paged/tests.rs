//! Unit tests of the directory of groups stored as a root over leaves
//! (RULES.md D3852, D3853, R-TEST-1), over groups of 2048 of wide rows,
//! so a leaf holds a few of their summaries.

use std::sync::Arc;

use super::{WRITING, leaf_groups, root};
use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::disk::shadow::ShadowFileSystem;
use crate::engine::rows::options::{Columns, LoadTo, Places};
use crate::engine::rows::{RowTable, TableFiles, TableOptions};
use crate::error::{Code, SqlError};
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::storage::{Row, TableStorage};
use crate::sync::lock_builtin;
use crate::txn::NO_TRANSACTION;
use crate::value::{DataType, Value};

/// Columns of each row, each a text whose bounds a summary keeps.
const WIDTH: usize = 24;
/// Rows of a group.
const GROUP: usize = 2048;
/// The high bit of a word, of a root's count followed by stamps and of
/// an open group's stamp.
const HIGH: u64 = 1_u64 << 63_u32;

fn types() -> Vec<DataType> {
    vec![DataType::varying(40); WIDTH]
}

fn row(n: usize) -> Row {
    (0..WIDTH).map(|c| Value::Char(format!("{c:02}-{n:036}").into())).collect()
}

fn options() -> TableOptions {
    TableOptions {
        columns: Some(Columns {
            group_rows: u32::try_from(GROUP).unwrap(),
            freeze_rows: 0,
            freeze_delay: 0,
            rewrite_fraction: crate::engine::rows::options::DEFAULT_REWRITE_FRACTION,
            compress: true,
            order: Places::default(),
            bloom: Places::default(),
            pax: false,
            imprints: true,
            sketch: Places::default(),
            load: LoadTo::Tree,
        }),
        ..TableOptions::default()
    }
}

/// A table of the column store in a shadowed file, and its files.
fn table() -> (Arc<RowTable>, TableFiles) {
    let crc: Arc<dyn crate::hash::HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let shadows = Arc::new(ShadowFileSystem::new(Arc::new(MemoryFileSystem::new()), Arc::clone(&crc)));
    let pager = Arc::new(Pager::create(&*shadows, std::path::Path::new("/rows"), crc, Pipeline::none(), 4096).unwrap());
    let pool = Arc::new(BufferPool::new(4096, Box::new(Clock::new(4096))).unwrap());
    let file = pool.add_pager(pager);
    let files = TableFiles::new(pool, file, Arc::new(crate::log::MemoryLog::new())).shadowed(shadows);
    (Arc::new(RowTable::create(&files, &types(), options()).unwrap()), files)
}

/// Inserts the rows of `groups` more groups past `from`, and freezes them.
fn grown(table: &RowTable, from: usize, groups: usize) {
    for n in from..groups.checked_mul(GROUP).and_then(|g| g.checked_add(from)).unwrap() {
        table.insert(NO_TRANSACTION, row(n)).unwrap();
    }
    table.gc(1, &mut |_, _, _| true).unwrap();
    while table.maintain(1, true).unwrap() {}
}

/// The first and last row id of each group of `table`'s directory.
fn ranges(table: &RowTable) -> Vec<(u64, u64)> {
    table.groups().unwrap().groups.iter().map(|e| (e.summary.first, e.summary.last)).collect()
}

/// `table` opened again from its files as its meta page names them.
fn reopened(table: &RowTable, files: &TableFiles) -> Arc<RowTable> {
    files.save_counts().unwrap();
    Arc::new(RowTable::open(files, table.meta(), &types(), options()).unwrap())
}

/// Verifies: [DESIGN] (RULES.md D3852) a leaf holds the groups that make
/// least the bytes a publish writes, its own summaries and the root, the
/// square root of 16 times the groups over a summary's bytes, and never
/// fewer than fill a page or than one.
#[test]
fn a_leaf_holds_the_groups_that_least_a_publish_writes() {
    assert_eq!(leaf_groups(10_000, 4000, 16_000), 6, "the square root of 40");
    assert_eq!(leaf_groups(10_000, 400, 16_000), 40, "a page's worth");
    assert_eq!(leaf_groups(1_000_000, 100, 4000), 400, "the square root of 160,000");
    assert_eq!(leaf_groups(0, 0, 0), 1);
}

/// Verifies: [DESIGN] (RULES.md D3852) a root reads back as its count,
/// the stamps of its open groups in place and 0 elsewhere, and its
/// leaves. One whose stamp names no group, whose leaves do not hold its
/// count, or that has bytes past its end is refused as corrupt.
#[test]
fn a_root_reads_back_its_count_stamps_and_leaves() {
    let words = |w: &[u64]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let read = root(&words(&[3 | HIGH, 1, 1, HIGH | 7, 2, 40, 2, 41, 1])).unwrap();
    assert_eq!((read.count, read.stamps, read.leaves), (3, vec![0, HIGH | 7, 0], vec![(40, 2), (41, 1)]));
    let plain = root(&words(&[2, 1, 40, 2])).unwrap();
    assert_eq!(plain.stamps, Vec::<u64>::new());
    let corrupt = |bytes: Vec<u8>| root(&bytes).err().map(|e: SqlError| e.code);
    assert_eq!(corrupt(words(&[2 | HIGH, 1, 2, 9, 1, 40, 2])), Some(Code::Corrupt), "a stamp past the groups");
    assert_eq!(corrupt(words(&[3, 1, 40, 2])), Some(Code::Corrupt), "leaves short of the count");
    assert_eq!(corrupt(words(&[2, 1, 40, 2, 0])), Some(Code::Corrupt), "bytes past its end");
    assert_eq!(corrupt(words(&[2, 1, 40])), Some(Code::Corrupt), "a leaf cut short");
}

/// Verifies: [DESIGN] (RULES.md D3852) each group frozen writes the pages
/// of the leaves past the last whole one and of the root alone, so the
/// pages a publish writes stay as many as the groups grow, while every
/// leaf before is kept. The table opened again reads the same groups.
#[test]
fn a_publish_writes_its_last_leaves_and_root_alone() {
    let (table, files) = table();
    let mut written = Vec::new();
    for n in 0_usize..48 {
        let before: Vec<u64> = lock_builtin(&table.frozen.paged).pages().iter().map(|p| p.0).collect();
        grown(&table, n.checked_mul(GROUP).unwrap(), 1);
        let after = lock_builtin(&table.frozen.paged).pages();
        written.push(after.iter().filter(|p| !before.contains(&p.0)).count());
    }
    let leaves = lock_builtin(&table.frozen.paged).leaves.len();
    assert!(leaves >= 8, "{leaves} leaves");
    let most = written.iter().skip(8).max().copied().unwrap();
    assert!(most <= written[..8].iter().max().copied().unwrap().saturating_add(2), "{written:?}");
    assert_eq!(ranges(&table).len(), 48);
    assert_eq!(ranges(&reopened(&table, &files)), ranges(&table));
}

/// Verifies: [DESIGN] (RULES.md D3852) a publish that fails at any of its
/// writes, a leaf's, the root's or the meta page's, leaves the directory
/// the meta page names whole, its groups those before it, as a crash there
/// would. The freeze is made once writes succeed, and the table opened
/// again reads the groups it then holds.
#[test]
fn a_publish_failed_at_each_write_leaves_the_stored_directory_whole() {
    let (table, files) = table();
    grown(&table, 0, 12);
    let stored = ranges(&table);
    for fail in 0_usize..3 {
        let mut left = fail;
        WRITING.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |_: &RowTable| {
                let now = left;
                left = left.saturating_sub(1);
                if now == 0 { Err(crate::engine::rows::corrupt("a write failed as the test asks")) } else { Ok(()) }
            }));
        });
        for n in 12 * GROUP..13 * GROUP {
            table.insert(NO_TRANSACTION, row(n)).unwrap();
        }
        table.gc(1, &mut |_, _, _| true).unwrap();
        // Maintenance may first sum up zones, so it is called until it fails or finds nothing to do.
        let failed = loop {
            match table.maintain(1, true) {
                Err(_) => break true,
                Ok(false) => break false,
                Ok(true) => {}
            }
        };
        assert!(failed, "failed at write {fail}");
        WRITING.with(|h| *h.borrow_mut() = None);
        assert_eq!(ranges(&table), stored, "the directory stands, failed at write {fail}");
        assert_eq!(ranges(&reopened(&table, &files)), stored, "the stored directory is whole, failed at write {fail}");
    }
    while table.maintain(1, true).unwrap() {}
    assert!(ranges(&table).len() > stored.len());
    assert_eq!(ranges(&reopened(&table, &files)), ranges(&table));
}

/// Verifies: [DESIGN] (RULES.md D3853) a publish writes the directory with
/// the directory's lock free, so a reader takes the groups as they stand
/// while it writes, and finds the new group once it is done.
#[test]
fn a_publish_writes_the_directory_with_its_lock_free() {
    let (table, _) = table();
    grown(&table, 0, 2);
    let free = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::clone(&free);
    WRITING.with(|h| {
        *h.borrow_mut() = Some(Box::new(move |t: &RowTable| {
            if t.frozen.directory.try_read().is_ok() {
                seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(())
        }));
    });
    grown(&table, 2 * GROUP, 1);
    WRITING.with(|h| *h.borrow_mut() = None);
    assert!(free.load(std::sync::atomic::Ordering::Relaxed) >= 2, "a leaf, the root and the meta page each written with the lock free");
    assert_eq!(ranges(&table).len(), 3);
}
