//! What a database counts of its work, as a server's
//! INFORMATION_SCHEMA.SERVER shows it and `Database::counted` gives it
//! (RULES.md D1487).

use std::sync::Arc;

use turborel::clock::{Clock, FixedClock};
use turborel::db::{Database, OpenOptions};
use turborel::value::Value;
use turborel::value::datetime::utc_of_unix;

use crate::backups::dir_target;
use crate::common::{Scratch, number, os, rows};

/// Verifies: [EXTENSION] RULES.md D1487. A database sums every session's
/// counts, of sessions running and ended. The rows its scans read and
/// its data changes wrote, as each one's ROW_COUNT says, are counted, and
/// when its last call ended by the database's clock. A handle that keeps
/// none of the database alive reads the same counts, and none once it is
/// gone.
#[test]
fn a_database_counts_the_rows_of_its_sessions() {
    let db = Database::new();
    let clock = Arc::new(FixedClock::at(1_000_000));
    db.set_clock(Arc::clone(&clock) as Arc<dyn Clock>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    assert_eq!(db.counted().sessions.last_ended, None, "none ended before a call");
    {
        let gone = db.session("APP");
        gone.run("INSERT INTO T VALUES (1), (2), (3)").unwrap();
        gone.commit().unwrap();
    }
    let s = db.session("APP");
    s.run("UPDATE T SET K = K + 10 WHERE K > 1").unwrap();
    clock.set(2_000_000);
    rows(&s, "SELECT K FROM T").unwrap();
    let counted = db.counted();
    assert_eq!(counted.sessions.rows_written, 5, "three inserted, two updated");
    assert!(counted.sessions.rows_read >= 6, "the update's scan and the query's read {}", counted.sessions.rows_read);
    assert_eq!(counted.sessions.last_ended, Some(utc_of_unix(2_000_000)), "the query's end");
    let counting = db.counting();
    assert_eq!(counting.now().map(|c| c.sessions), Some(counted.sessions));
    drop((s, db));
    assert_eq!(counting.now(), None, "gone");
}

/// Verifies: [EXTENSION] RULES.md D1487. A database kept in files counts
/// its data file's pool and pages and its log's bytes, which grow as rows
/// are written and a checkpoint runs, and its bytes on disk as the storage
/// limit counts them. With ARCHIVE.MODE OFF it shows no
/// bytes pending the archive. With it ON, after a round of the archiver
/// every record is archived and none is pending, until another is
/// written.
#[test]
fn a_database_counts_its_files_and_its_archive() {
    let scratch = Scratch::new("database-counts");
    let db = Database::new();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    let before = db.counted();
    assert_eq!(before.archive_pending_bytes, None, "archiving off");
    assert_eq!(before.bytes_on_disk, Some(db.bytes_on_disk().unwrap()), "the storage limit's count");
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V VARCHAR(200))").unwrap();
    let s = db.session("APP");
    for k in 0..50 {
        s.run(&format!("INSERT INTO T VALUES ({k}, '{k:0>150}')")).unwrap();
        s.commit().unwrap();
    }
    db.checkpoint().unwrap();
    rows(&s, "SELECT COUNT(*) FROM T").unwrap();
    let after = db.counted();
    assert!(after.log_bytes > before.log_bytes, "the log grew");
    assert!(after.pages_written > before.pages_written, "the checkpoint wrote pages");
    assert!(after.pool_hits + after.pool_misses > before.pool_hits + before.pool_misses, "the pool was asked");
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(dir_target(&scratch.path("archive")).into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    db.archive_now().unwrap();
    assert_eq!(db.counted().archive_pending_bytes, Some(0), "every record archived");
    s.run("INSERT INTO T VALUES (100, 'x')").unwrap();
    s.commit().unwrap();
    assert!(db.counted().archive_pending_bytes.is_some_and(|b| b > 0), "a record not yet archived");
}
