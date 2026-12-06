//! \[EXTENSION\] Branches of transactions over ranges that change
//! definitions (RULES.md D3780). A branch prepared keeps the definitions
//! it changed unseen, publishes them as it commits and drops them as it
//! rolls back, outlasts a crash and a promotion with them, and changes
//! definitions or rows, not both.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::log::{Log, Lsn, MemoryLog};

use crate::common::{Scratch, after_crash, exec, rows};

/// Schema APP with T (K, V) keyed by K, a row committed.
fn base(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    s.commit().unwrap();
}

/// Prepares as branch `name`, at hybrid time `time`, a transaction that
/// ran `sql` in a session of `db`.
fn prepared(db: &Database, name: &str, time: u64, sql: &[&str]) {
    let s = db.session("APP");
    for statement in sql {
        exec(&s, statement).unwrap();
    }
    s.prepare_branch(name.as_bytes(), time, &[]).unwrap();
}

/// The tables of schema APP a new session of `db` sees, by name.
fn tables(db: &Database) -> Vec<String> {
    let sql = "SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = 'APP' ORDER BY TABLE_NAME";
    rows(&db.session("APP"), sql).unwrap()
}

/// The branch that makes table U and adds a column to T.
const DEFINES: [&str; 2] = ["CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY)", "ALTER TABLE T ADD COLUMN W INTEGER"];

/// Verifies: [EXTENSION] RULES.md D3780. A branch that made a table and
/// altered another shows neither while it is prepared, and both once it
/// is told to commit, the new table taking rows; one rolled back leaves
/// the definitions as they were.
#[test]
fn a_branch_publishes_its_definitions_as_it_commits() {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    base(&db);
    prepared(&db, "made", 7, &DEFINES);
    assert_eq!(tables(&db), ["T"], "nothing shown while prepared");
    db.commit_branch(b"made", 8).unwrap();
    assert_eq!(tables(&db), ["T", "U"]);
    let s = db.session("APP");
    exec(&s, "INSERT INTO U VALUES (1)").unwrap();
    assert_eq!(rows(&s, "SELECT K, V, W FROM T").unwrap(), ["1,10,NULL"]);
    s.commit().unwrap();
    prepared(&db, "dropped", 9, &["CREATE TABLE X (K INTEGER NOT NULL PRIMARY KEY)"]);
    db.rollback_branch(b"dropped").unwrap();
    assert_eq!(tables(&db), ["T", "U"]);
}

/// Verifies: [EXTENSION] RULES.md D3780, D3776 (a branch kept again). A
/// database crashed with a branch prepared that changed definitions holds
/// it prepared once opened again, its definitions unseen, and publishes
/// them as it is told to commit; a crash after keeps them.
#[test]
fn a_branch_keeps_its_definitions_through_a_crash() {
    let scratch = Scratch::new("branch-defined");
    let dir = scratch.path("db");
    let open = || {
        let db = Database::new();
        db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        db
    };
    let crashed = open();
    base(&crashed);
    prepared(&crashed, "made", 21, &DEFINES);
    let db = open();
    assert_eq!(db.prepared_branches().len(), 1);
    assert_eq!(tables(&db), ["T"]);
    db.commit_branch(b"made", 22).unwrap();
    assert_eq!(tables(&db), ["T", "U"]);
    let again = open();
    assert!(again.prepared_branches().is_empty());
    assert_eq!(tables(&again), ["T", "U"]);
    assert_eq!(rows(&again.session("APP"), "SELECT K, V, W FROM T").unwrap(), ["1,10,NULL"]);
    drop((crashed, db));
}

/// Verifies: [EXTENSION] RULES.md D3780, D3776 (a branch kept again by a
/// promotion). A standby promoted holds prepared a branch its primary
/// prepared that made a table, and makes it as the branch commits.
#[test]
fn a_promoted_standby_keeps_a_branchs_definitions() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    base(&primary);
    prepared(&primary, "moved", 31, &DEFINES);
    primary.write_held().unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    standby.promote(Arc::new(MemoryLog::new())).unwrap();
    assert_eq!(standby.prepared_branches().len(), 1);
    assert_eq!(tables(&standby), ["T"]);
    standby.commit_branch(b"moved", 32).unwrap();
    assert_eq!(tables(&standby), ["T", "U"]);
}

/// Verifies: [EXTENSION] RULES.md D3780 [ISO/IEC 9075-2:2023 §9.17 GR11].
/// A branch that changed both definitions and rows is refused with
/// SQLSTATE 25007 and rolled back, as one kept again after a crash makes
/// its rows before its definitions are published.
#[test]
fn a_branch_changes_definitions_or_rows_not_both() {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    base(&db);
    let s = db.session("APP");
    exec(&s, "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    exec(&s, "INSERT INTO T VALUES (2, 20)").unwrap();
    let refused = s.prepare_branch(b"mixed", 41, &[]).unwrap_err();
    assert_eq!(refused.sqlstate().as_str(), "25007", "{refused:?}");
    assert!(db.prepared_branches().is_empty());
    assert_eq!(tables(&db), ["T"]);
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T").unwrap(), ["1"]);
}
