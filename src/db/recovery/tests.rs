//! Unit tests of how recovery takes back an index's entries (RULES.md
//! R-TEST-2 robustness).

use std::sync::Arc;

use super::*;
use crate::index::{Entries, KeyOrder, Probe};
use crate::value::Value;

/// An index that keeps every entry it is told to remove.
struct Stuck;

impl Index for Stuck {
    fn insert(&self, _key: Key, _row: RowId) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _key: &Key, _row: RowId) -> Result<()> {
        Ok(())
    }
    fn rows(&self, _key: &Key) -> Result<Vec<RowId>> {
        Ok(vec![7])
    }
    fn estimate(&self, _probe: &Probe) -> Option<usize> {
        None
    }
    fn search(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Entries {
        Box::new(std::iter::empty())
    }
}

/// Verifies: [DESIGN] Taking back the entries of a row
/// an index never lets go fails with SQLCODE -910 once the bound is
/// reached. A row the index does not hold needs nothing. Regression test.
/// The bound was reached silently, and recovery went on with the entry
/// still there.
#[test]
fn a_row_an_index_never_lets_go_fails_to_be_taken_back() {
    let key = Key(vec![Value::Null]);
    let e = take_back(&Stuck, &key, 7).unwrap_err();
    assert_eq!(e.code, Code::Api, "{e:?}");
    assert!(take_back(&Stuck, &key, 8).is_ok());
}

/// An index that holds no entry and counts each removal asked of it.
#[derive(Default)]
struct Empty(std::sync::atomic::AtomicUsize);

impl Index for Empty {
    fn insert(&self, _key: Key, _row: RowId) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _key: &Key, _row: RowId) -> Result<()> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn remove_every(&self, _key: &Key, _row: RowId) -> Result<Option<bool>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Some(false))
    }
    fn rows(&self, _key: &Key) -> Result<Vec<RowId>> {
        Ok(Vec::new())
    }
    fn estimate(&self, _probe: &Probe) -> Option<usize> {
        None
    }
    fn search(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Entries {
        Box::new(std::iter::empty())
    }
}

/// Verifies: [DESIGN] An entry an index does not hold is only looked up
/// when it is taken back, never removed, as a removal latches its page for
/// writing and so has the page written back though nothing in it changed
/// (RULES.md D1497). Regression test. Every entry was removed at once, and
/// recovery wrote back pages it never changed.
#[test]
fn an_entry_an_index_does_not_hold_is_taken_back_without_a_removal() {
    let index = Empty::default();
    take_back(&index, &Key(vec![Value::Null]), 7).unwrap();
    assert_eq!(index.0.load(std::sync::atomic::Ordering::Relaxed), 0, "no removal of an entry not held");
}

/// The index entries mending reads as a database opens after a crash, of
/// `rows` rows of one key checkpointed, then `touched` more of the key
/// inserted after the checkpoint, which recovery redoes and mends.
fn mended_visits(rows: u32, touched: u32) -> u64 {
    use crate::db::{OpenOptions, Opened};
    use crate::disk::io::FileSystem;
    let fs: Arc<dyn FileSystem> = Arc::new(crate::disk::memory::MemoryFileSystem::new());
    let dir = std::path::Path::new("/mended");
    let number = |n: i64| Value::Exact(crate::value::Decimal::new(i128::from(n), 0));
    // On this thread alone, as the count kept for the test is its own.
    let open = || {
        let db = Database::new();
        db.set_setting("EXECUTOR.WORKERS", &number(1)).unwrap();
        let opened = db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
        db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
        db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
        db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
        (db, opened)
    };
    let (crashed, _) = open();
    crashed.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL, V CHAR(8))").unwrap();
    crashed.create_index("T_V", "APP.T", &["V"], "btree").unwrap();
    let s = crashed.session("APP");
    for k in 0..rows.saturating_add(touched) {
        if k == rows {
            s.commit().unwrap();
            crashed.checkpoint().unwrap();
        }
        s.run(&format!("INSERT INTO T VALUES ({k}, 'same')")).unwrap();
    }
    s.commit().unwrap();
    drop((s, crashed));
    crate::index::VISITED.with(|v| v.set(0));
    let (db, opened) = open();
    let visits = crate::index::VISITED.with(std::cell::Cell::get);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone >= u64::from(touched)), "{opened:?}");
    let count = db.session("APP").open_cursor("SELECT COUNT(*) FROM T WHERE V = 'same'").unwrap().fetch().unwrap().unwrap();
    assert_eq!(count.first().map(ToString::to_string), Some(rows.saturating_add(touched).to_string()), "every row by its index");
    visits
}

/// Verifies: [DESIGN] RULES.md D1497. Mending an index after a crash looks
/// up each entry of a row recovery touched, so the entries it reads do not
/// grow with the rows that share the key. Twenty rows of a key are redone
/// over 200, then over 4000, checkpointed before, and the mending reads as
/// many entries of both. Every row is found by its index after. Regression
/// test (R-TEST-7). Mending gathered every row of the key for each entry it
/// asked of, so an open after a crash took as long as the rows that share
/// a key, and a large database did not open in a unit's time.
#[test]
fn mending_reads_as_much_however_many_rows_share_a_key() {
    let (few, many) = (mended_visits(200, 20), mended_visits(4000, 20));
    assert!(few > 0, "the index was mended");
    assert!(many <= few.saturating_mul(2), "{many} entries read over 4000 rows of the key, {few} over 200");
}

/// Verifies: [DESIGN] RULES.md D1497. The indexes reopened by an image
/// captured at a position may hold what a change logged before it made,
/// and what one logged at or before a later checkpoint record made, and
/// nothing else; with no capture known, they may hold anything.
#[test]
fn indexes_reopened_hold_only_changes_before_their_capture() {
    let none = Analysis::default();
    assert!(none.may_hold(Lsn(u64::MAX)), "no capture known");
    let image = Analysis::captured_at(Some(Lsn(100)));
    assert!(image.may_hold(Lsn(99)));
    assert!(!image.may_hold(Lsn(100)), "a change at the capture is after it");
    let mut later = Analysis::captured_at(Some(Lsn(100)));
    later.checkpointed = Some(Lsn(150));
    assert!(later.may_hold(Lsn(150)), "a later capture is before its record");
    assert!(!later.may_hold(Lsn(151)));
}

// Stale entries of an index whose structure the log holds (RULES.md
// D1584).
mod stale;
