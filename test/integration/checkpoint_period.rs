//! Checkpoints by time (RULES.md D3960). Once CHECKPOINT.AFTER_MS has
//! passed on the database's clock since the last checkpoint ended, with
//! something logged since, a transaction's end has one due. A database
//! that logs nothing takes none, and zero takes none by time. A database
//! that went still after it logged takes one all the same, its checkpoint
//! thread looking again as the period ends.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use turborel::clock::{Clock, FixedClock};
use turborel::db::{Database, OpenOptions, Session};
use turborel::threads::JobPolicy;

use crate::common::{Scratch, after_crash, rows};

/// A database opened in `dir`, owned by ANN, its other checkpoints'
/// bounds set past reach, so a checkpoint comes due by time alone, after
/// `period` milliseconds. It runs its background work as JOBS.POLICY
/// `policy` says, and ANN's session is returned with it.
fn by_time(dir: &std::path::Path, policy: JobPolicy, period: i64) -> (Database, Session) {
    let db = Database::new();
    db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    db.set_job_policy(policy).unwrap();
    db.create_user("ANN", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    let s = db.session("ANN");
    s.run("SET DATABASE CHECKPOINT.AFTER_CHANGES = 9223372036854775807").unwrap();
    s.run("SET DATABASE CHECKPOINT.AFTER_BYTES = 9223372036854775807").unwrap();
    s.run(&format!("SET DATABASE CHECKPOINT.AFTER_MS = {period}")).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER)").unwrap();
    (db, s)
}

/// Inserts a row as `s`, and commits.
fn insert(s: &Session, k: i64) {
    s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
    s.commit().unwrap();
}

/// The checkpoints `db` has taken after it ran what is due.
fn taken(db: &Database) -> u64 {
    db.run_due().unwrap();
    db.checkpoints_taken()
}

/// Verifies: [DESIGN] RULES.md D3960. On a clock that stands still where
/// it is set, a transaction that logs a row before CHECKPOINT.AFTER_MS has
/// passed has no checkpoint due, and one at the bound has one due. With
/// nothing logged, however long after, none is. At zero none is by time,
/// and a period below zero is refused. Each is set by SET DATABASE.
#[test]
fn a_checkpoint_comes_due_by_time() {
    let scratch = Scratch::new("checkpoint-period");
    let clock = Arc::new(FixedClock::at(0));
    let (db, s) = by_time(&scratch.path("db"), JobPolicy::Manual, 1_000);
    db.set_clock(Arc::clone(&clock) as Arc<dyn Clock>).unwrap();
    db.checkpoint().unwrap();
    let begun = taken(&db);
    clock.set(999_999);
    insert(&s, 1);
    assert_eq!(taken(&db), begun, "a microsecond short of the period");
    clock.set(1_000_000);
    insert(&s, 2);
    assert_eq!(taken(&db), begun + 1, "at the period, a row logged");
    clock.set(60_000_000);
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T").unwrap(), ["2"]);
    s.commit().unwrap();
    assert_eq!(taken(&db), begun + 1, "nothing logged since, however long after");
    s.run("SET DATABASE CHECKPOINT.AFTER_MS = 0").unwrap();
    s.commit().unwrap();
    let off = taken(&db);
    clock.set(120_000_000);
    insert(&s, 3);
    assert_eq!(taken(&db), off, "zero takes none by time");
    let refused = s.run("SET DATABASE CHECKPOINT.AFTER_MS = -1").is_err();
    assert!(refused, "a period below zero");
    drop(s);
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D3960. Under AUTOMATIC, a database that
/// logs a row and then goes still, no transaction ending after, takes a
/// checkpoint once CHECKPOINT.AFTER_MS has passed, its thread looking again
/// on its own, and then no more while nothing is logged.
#[test]
fn a_still_database_takes_its_checkpoint_by_time() {
    let scratch = Scratch::new("checkpoint-period-still");
    let (db, s) = by_time(&scratch.path("db"), JobPolicy::Automatic, 50);
    db.checkpoint().unwrap();
    let begun = db.checkpoints_taken();
    insert(&s, 1);
    let mut waited = 0;
    while db.checkpoints_taken() == begun && waited < 3_000 {
        thread::sleep(Duration::from_millis(10));
        waited += 1;
    }
    assert_eq!(db.checkpoints_taken(), begun + 1, "taken by time, nothing ending after the row");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(db.checkpoints_taken(), begun + 1, "none while nothing is logged");
    drop(s);
    db.close().unwrap();
}
