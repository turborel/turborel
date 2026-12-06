//! \[EXTENSION\] Branches of transactions over ranges that change
//! definitions (RULES.md D3780). A branch prepared keeps the definitions
//! it changed unseen, publishes them as it commits and drops them as it
//! rolls back, outlasts a crash and a promotion with them, and changes
//! definitions or rows, not both.

use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, OpenOptions, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::params::Params;
use turborel::span::{Bounds, Interval, Ranger};
use turborel_test_support::spans::LocalRanges;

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
    assert!(again.prepared_branches().is_empty(), "the branch committed");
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
    assert!(db.prepared_branches().is_empty(), "the branch rolled back");
    assert_eq!(tables(&db), ["T"]);
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T").unwrap(), ["1"]);
}

/// Three ranges of one spanning database, databases of this process: range
/// 1's the coordinator's, given the ranger, each with schema APP and told
/// its bounds, range 1 below 2 below 3. Range 2 holds the keys of the
/// first table range 1 makes, its tag the first range 1 draws, and range
/// 3 those of every later one.
fn chain() -> ([Database; 3], Arc<LocalRanges>) {
    let dbs: [Database; 3] = std::array::from_fn(|_| {
        let db = Database::new();
        db.set_log(Arc::new(MemoryLog::new())).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION APP").unwrap();
        db
    });
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &dbs[1]);
    ranges.hold(3, &dbs[2]);
    let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
    dbs[0].set_ranger(Some(given)).unwrap();
    let first = ((1_u64 << 40_u32) + 1_u64).to_be_bytes().to_vec();
    let second = ((1_u64 << 40_u32) + 2_u64).to_be_bytes().to_vec();
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(first.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low: first, high: Some(second.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: second, high: None }, (2, 0))).unwrap();
    (dbs, ranges)
}

/// The span tag of APP's table `name` in `db`, None if it has none.
fn tag(db: &Database, name: &str) -> Option<u64> {
    db.span_tag(&QualifiedName { auth: "APP".into(), ident: name.into() }).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3786, D3771. A table made on range 1 of
/// a spanning database is made on ranges 2 and 3 too, as the chain of
/// their bounds leads from range 1, each with the span tag range 1 drew,
/// once the transaction commits, and on none before. Its rows are written
/// on range 2, which holds its keys, and read from range 1. An index made
/// after is on every range.
#[test]
fn a_definition_runs_on_every_range_of_the_chain() {
    let (dbs, _ranges) = chain();
    let s = dbs[0].session("APP");
    exec(&s, "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    assert_eq!(tag(&dbs[1], "U"), None, "nothing shown before the commit");
    s.commit().unwrap();
    let drawn = tag(&dbs[0], "U").unwrap();
    assert!(drawn != 0);
    assert_eq!([tag(&dbs[1], "U"), tag(&dbs[2], "U")], [Some(drawn), Some(drawn)]);
    exec(&s, "INSERT INTO U VALUES (1, 10), (2, 20)").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT K, V FROM U ORDER BY K").unwrap(), ["1,10", "2,20"]);
    assert_eq!(rows(&dbs[1].session("APP"), "SELECT COUNT(*) FROM U").unwrap(), ["2"], "range 2 holds U's keys");
    exec(&s, "CREATE INDEX UV ON U (V)").unwrap();
    s.commit().unwrap();
    for db in &dbs[1..] {
        let sql = "SELECT INDEX_NAME FROM INFORMATION_SCHEMA.INDEXES WHERE INDEX_NAME = 'UV'";
        assert_eq!(rows(&db.session("APP"), sql).unwrap(), ["UV"]);
    }
}

/// Verifies: [EXTENSION] RULES.md D3786, D3780. A definition one range
/// refuses fails its statement on every range: a table range 3 holds
/// already is made on none, and the transaction goes on. One rolled back
/// leaves nothing on any range.
#[test]
fn a_definition_refused_on_one_range_is_on_none() {
    let (dbs, _ranges) = chain();
    let third = dbs[2].session("APP");
    exec(&third, "CREATE TABLE X (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    third.commit().unwrap();
    let s = dbs[0].session("APP");
    let refused = exec(&s, "CREATE TABLE X (K INTEGER NOT NULL PRIMARY KEY)");
    assert!(refused.is_err(), "{refused:?}");
    s.commit().unwrap();
    assert_eq!([tag(&dbs[0], "X"), tag(&dbs[1], "X")], [None, None]);
    exec(&s, "CREATE TABLE Y (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    s.rollback().unwrap();
    assert_eq!([tag(&dbs[0], "Y"), tag(&dbs[1], "Y"), tag(&dbs[2], "Y")], [None, None, None]);
}

/// Verifies: [EXTENSION] RULES.md D3780 [ISO/IEC 9075-2:2023 §9.17 GR11].
/// A transaction that wrote rows on range 2 is refused a definition with
/// SQLSTATE 25007, and one that changed definitions is refused rows on
/// range 2, where it defined too.
#[test]
fn a_transaction_over_ranges_does_not_mix_definitions_and_rows() {
    let (dbs, _ranges) = chain();
    let s = dbs[0].session("APP");
    exec(&s, "CREATE TABLE U (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    s.commit().unwrap();
    exec(&s, "INSERT INTO U VALUES (1, 10)").unwrap();
    let refused = s.execute("CREATE TABLE W (K INTEGER NOT NULL PRIMARY KEY)", &mut Params::new()).unwrap_err();
    assert_eq!(refused.sqlstate().as_str(), "25007", "{refused:?}");
    s.rollback().unwrap();
    exec(&s, "CREATE TABLE W (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    assert!(exec(&s, "INSERT INTO U VALUES (2, 20)").is_err(), "rows of range 3, which defined W");
    s.rollback().unwrap();
}
