//! \[EXTENSION\] Tables a branch made, written once it committed, however
//! the database came by them (RULES.md D3780, D4233). A branch that made
//! a table publishes it with its storage and lock, as a local definition
//! does, whether it committed as it was told, after a crash kept it, on a
//! standby promoted, or replayed whole on a standby or as the database
//! opens again.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::txn::LockWait;

use crate::common::{Scratch, after_crash, exec, rows};

/// Schema APP with T (K) keyed by K.
fn base(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
}

/// Prepares as branch `name`, at hybrid time `time`, a transaction making
/// table U.
fn prepared(db: &Database, name: &str, time: u64) {
    let s = db.session("APP");
    exec(&s, "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    s.prepare_branch(name.as_bytes(), time, &[]).unwrap();
}

/// Whether a new session of `db` writes a row of U and reads it back.
fn writes_u(db: &Database) -> Result<Vec<String>, String> {
    let s = db.session("APP");
    exec(&s, "INSERT INTO U VALUES (1)").map_err(|e| format!("{e:?}"))?;
    s.commit().map_err(|e| format!("{e:?}"))?;
    rows(&s, "SELECT K FROM U").map_err(|e| format!("{e:?}"))
}

/// Verifies: [EXTENSION] RULES.md D3780. A table a branch made is written
/// once the branch commits as it is told.
#[test]
fn a_table_a_branch_made_is_written_once_it_commits() {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    base(&db);
    prepared(&db, "made", 7);
    db.commit_branch(b"made", 8).unwrap();
    assert_eq!(writes_u(&db), Ok(vec!["1".to_string()]));
}

/// Verifies: [EXTENSION] RULES.md D4233, D3780, D3776. A table a branch
/// made is written once the branch, kept again after a crash, commits,
/// and again after the next crash, its definitions logged by the
/// transaction that kept it. Regression test (R-TEST-7): a branch kept
/// again that only made a table had written nothing, so its commit rolled
/// back and the table never was.
#[test]
fn a_table_a_branch_kept_again_made_is_written_once_it_commits() {
    let scratch = Scratch::new("branch-republished-kept");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    prepared(&crashed, "made", 21);
    let kept = open();
    kept.commit_branch(b"made", 22).unwrap();
    assert_eq!(writes_u(&kept), Ok(vec!["1".to_string()]));
    let db = open();
    let s = db.session("APP");
    assert_eq!(rows(&s, "SELECT K FROM U").map_err(|e| format!("{e:?}")), Ok(vec!["1".to_string()]));
    drop((crashed, kept));
}

/// Verifies: [EXTENSION] RULES.md D4233, D3776. A branch kept again after
/// a crash holds the table it made, so no other transaction makes one of
/// its name while it waits, and a second crash keeps it again with it.
#[test]
fn a_branch_kept_again_holds_the_table_it_made_through_another_crash() {
    let scratch = Scratch::new("branch-republished-twice");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db.set_lock_wait(LockWait::NoWait).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    prepared(&crashed, "made", 61);
    let kept = open();
    let s = kept.session("APP");
    assert!(exec(&s, "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY)").is_err(), "U's name is held");
    drop(s.rollback());
    let again = open();
    again.commit_branch(b"made", 62).unwrap();
    assert_eq!(writes_u(&again), Ok(vec!["1".to_string()]));
    drop((crashed, kept));
}

/// Verifies: [EXTENSION] RULES.md D3780. A table a branch made and
/// committed is written once the database opens again from its files.
#[test]
fn a_table_a_branch_made_is_written_after_a_crash() {
    let scratch = Scratch::new("branch-republished-crash");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    prepared(&crashed, "made", 31);
    crashed.commit_branch(b"made", 32).unwrap();
    let db = open();
    assert_eq!(writes_u(&db), Ok(vec!["1".to_string()]));
    drop(crashed);
}

/// A primary logging to a log in memory, and a standby, given the
/// primary's records from the start, promoted.
fn promoted(log: &Arc<MemoryLog>) -> Database {
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    standby
}

/// Verifies: [EXTENSION] RULES.md D4233, D3780. A table a branch made is
/// written on a standby promoted with the branch prepared, once it commits
/// there. Regression test (R-TEST-7): the branch kept again on promotion
/// had written nothing, so its commit rolled back and the table never was.
#[test]
fn a_table_a_branch_made_is_written_on_a_standby_promoted_before_it_commits() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    base(&primary);
    prepared(&primary, "moved", 41);
    primary.write_held().unwrap();
    let standby = promoted(&log);
    standby.commit_branch(b"moved", 42).unwrap();
    assert_eq!(writes_u(&standby), Ok(vec!["1".to_string()]));
}

/// Verifies: [EXTENSION] RULES.md D3780. A table a branch made and
/// committed is written on a standby that replayed both, promoted.
#[test]
fn a_table_a_branch_made_is_written_on_a_standby_promoted_after_it_commits() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    base(&primary);
    prepared(&primary, "moved", 51);
    primary.commit_branch(b"moved", 52).unwrap();
    primary.write_held().unwrap();
    let standby = promoted(&log);
    assert_eq!(writes_u(&standby), Ok(vec!["1".to_string()]));
}
