//! Tests of a hash index's key that many rows share (RULES.md D2751). A
//! look up of one row and a remove read as much however many rows share
//! the key, and an index of such a key mended after a crash holds what a
//! rebuild holds.

use std::path::Path;

use super::*;
use crate::db::{Database, OpenOptions, Opened};
use crate::disk::buffer::Clock;
use crate::disk::encoding::Pipeline;
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::value::Decimal;

/// The pages read and the entries compared by three look ups of rows of a
/// key of `rows` rows, held and not, and a remove of one, in an index in a
/// pool of 8 frames of 4 KiB pages.
fn work(rows: u64) -> (u64, u64) {
    let pager =
        Pager::create(&MemoryFileSystem::new(), Path::new("/h"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap();
    let pool = Arc::new(BufferPool::new(8, Box::new(Clock::new(8))).unwrap());
    let file = pool.add_pager(Arc::new(pager));
    let index = HashMethod::new(Arc::clone(&pool), file).create(&[CODE]).unwrap();
    let key = Key(vec![Value::Char("HOT".into())]);
    for row in 1..=rows {
        index.insert(key.clone(), row).unwrap();
    }
    let read = || {
        let counts = pool.counts();
        counts.hits.saturating_add(counts.misses)
    };
    crate::index::VISITED.with(|v| v.set(0));
    let before = read();
    assert!(index.holds(&key, 1).unwrap() && index.holds(&key, rows).unwrap());
    assert!(!index.holds(&key, rows.saturating_add(1)).unwrap());
    index.remove(&key, rows >> 1_u32).unwrap();
    let read_now = read().saturating_sub(before);
    assert!(!index.holds(&key, rows >> 1_u32).unwrap(), "the row removed");
    (read_now, crate::index::VISITED.with(std::cell::Cell::get))
}

/// Verifies: [DESIGN] RULES.md D2751, D1497. Three look ups of rows of a
/// key of 20,000 rows, one row it lacks among them, and a remove of one,
/// read as many pages as for a key of 2,000, within a tree's level more,
/// and compare no more entries than two pages hold a look up. Regression
/// test (R-TEST-7). A look up and a remove read the key's whole chain of
/// pages, as many as its rows, so mending a hash index after a crash took
/// the rows that share a key times the rows recovery touched.
#[test]
fn a_look_up_and_a_remove_read_as_much_however_many_rows_share_a_key() {
    let (few, many) = (work(2_000), work(20_000));
    assert!(many.0 <= few.0.saturating_add(16), "{} pages read over 20,000 rows of the key, {} over 2,000", many.0, few.0);
    assert!(many.1 <= 2_000, "{} entries compared over 20,000 rows of the key", many.1);
}

/// `n` as a setting's value.
fn number(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// A database of files in `fs`, its checkpoints only when asked.
fn opened(fs: &Arc<dyn FileSystem>) -> (Database, Opened) {
    let db = Database::new();
    db.set_setting("EXECUTOR.WORKERS", &number(1)).unwrap();
    let opened = db.open_files(fs, Path::new("/hot"), &OpenOptions::default()).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
    (db, opened)
}

/// The entries of index `name` of `db`, its structure found sound.
fn held(db: &Database, name: &str) -> Vec<String> {
    let contents = Arc::clone(db.snapshot().unwrap().index_of(name).unwrap()).contents().unwrap();
    assert_eq!(contents.broken, Vec::<String>::new(), "{name} is sound");
    contents.entries
}

/// Verifies: [DESIGN] RULES.md D2751, D1497, D25. A hash index whose key
/// 'same' has 3,000 rows and key 'edge' 400, both in trees, is
/// checkpointed. Then 2,000 rows of 'same' are added and 2,500 deleted,
/// 'edge' is cut to 40 rows, so its rows go back to its chain, and that is
/// committed. A second transaction adds and deletes more of 'same' and is
/// left open as another commits, and the database crashes. Opened again,
/// the index mended from its checkpoint holds, entry by entry, what an
/// index of the same definition made anew over the recovered table holds,
/// an entry for each row, and finds as many rows of each key as the
/// table's rows hold.
#[test]
fn a_hot_key_mended_after_a_crash_holds_what_a_rebuild_holds() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (crashed, _) = opened(&fs);
    crashed.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL, V CHAR(8))").unwrap();
    let s = crashed.session("APP");
    for k in 0..3_400_u32 {
        let v = if k < 3_000_u32 { "same" } else { "edge" };
        s.run(&format!("INSERT INTO T VALUES ({k}, '{v}')")).unwrap();
    }
    s.commit().unwrap();
    crashed.create_index("T_V", "APP.T", &["V"], "hash").unwrap();
    crashed.checkpoint().unwrap();
    for k in 10_000..12_000_u32 {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'same')")).unwrap();
    }
    s.run("DELETE FROM T WHERE K < 2500 OR (K >= 3000 AND K < 3360)").unwrap();
    s.commit().unwrap();
    for k in 20_000..20_300_u32 {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'same')")).unwrap();
    }
    s.run("DELETE FROM T WHERE K >= 2500 AND K < 2700").unwrap();
    let other = crashed.session("APP");
    other.run("INSERT INTO T VALUES (30000, 'other')").unwrap();
    other.commit().unwrap();
    drop((s, other, crashed));
    let (db, opened) = opened(&fs);
    assert!(matches!(opened, Opened::Recovered(ref report) if report.redone > 0), "{opened:?}");
    db.create_index("T_W", "APP.T", &["V"], "hash").unwrap();
    let (mended, rebuilt) = (held(&db, "T_V"), held(&db, "T_W"));
    assert_eq!(mended, rebuilt, "the mended index holds what a rebuild holds");
    let reader = db.session("APP");
    let count = |sql: &str| reader.open_cursor(sql).unwrap().fetch().unwrap().unwrap().first().map(ToString::to_string);
    assert_eq!(Some(mended.len().to_string()), count("SELECT COUNT(*) FROM T"), "an entry a row");
    for v in ["same", "edge", "other"] {
        let (by_index, by_rows) = (format!("V = '{v}'"), format!("V || '' = '{v}'"));
        let (found, held_rows) =
            (count(&format!("SELECT COUNT(*) FROM T WHERE {by_index}")), count(&format!("SELECT COUNT(*) FROM T WHERE {by_rows}")));
        assert_eq!(found, held_rows, "{v} by its index");
    }
}
