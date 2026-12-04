//! A change a held database refuses, refused before it touches storage
//! (RULES.md D57, D2940). A session of a database following its group's
//! log, or of one deposed as primary, is refused a change of a logged table,
//! a definition, an index and a sequence's next value as SQLCODE -917. The
//! refusal comes as the change begins, before a row reaches the table, so a
//! replay meanwhile never meets a version of a transaction that cannot
//! commit, made at a row id its primary gave a row of its own.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::txn::on_row_logged;
use turborel::value::Value;

use crate::common::{exec, rows};
use crate::following::{Given, give, last, primary};

/// The rows of `table`, as `db` shows them.
fn shown_of(db: &Database, table: &str) -> Vec<String> {
    rows(&db.session("APP"), &format!("SELECT * FROM {table} ORDER BY K")).unwrap()
}

/// T's rows, as `db` shows them.
fn shown(db: &Database) -> Vec<String> {
    shown_of(db, "T")
}

/// A primary logging to `log`, as `primary` makes it, with a table B of a
/// large object and a sequence Q, one value drawn.
fn primary_of_more(log: &Arc<MemoryLog>) -> Database {
    let db = primary(log);
    let s = db.session("APP");
    for sql in ["CREATE TABLE B (K INTEGER, C CLOB(1K))", "CREATE SEQUENCE Q", "INSERT INTO B VALUES (NEXT VALUE FOR Q, 'b')"] {
        exec(&s, sql).unwrap();
        s.commit().unwrap();
    }
    db
}

/// A database opened from a new directory to follow `log`, given the log
/// through its end.
fn following(log: &Arc<MemoryLog>) -> Database {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    give(&db, log, holds, last(log));
    db
}

/// The records of `log` after `holds` given to `db` as `hook`, set to run
/// as the next row change on this thread is logged, runs: what the replay
/// answered, once it ran.
fn given_as_logged(db: &Database, log: &Arc<MemoryLog>, holds: Lsn) -> Rc<RefCell<Option<Result<Lsn>>>> {
    let replayed = Rc::new(RefCell::new(None));
    let (db, log, answer) = (db.clone(), Arc::clone(log), Rc::clone(&replayed));
    let hook = move || {
        let records: Vec<_> = log.read_from(Lsn(holds.0 + 1_u64)).collect();
        *answer.borrow_mut() = Some(Standby::replay(&db, &mut records.into_iter()));
    };
    assert!(on_row_logged(Some(Box::new(hook))).is_none());
    replayed
}

/// `sql` run by a session of APP of `db`, which is refused (SQLCODE -917)
/// before it logs a row change, so before it writes one.
fn refused_unwritten(db: &Database, sql: &str) {
    assert!(on_row_logged(Some(Box::new(|| ()))).is_none());
    assert_eq!(exec(&db.session("APP"), sql).err(), Some(Code::TransactionState), "{sql}");
    assert!(on_row_logged(None).is_some(), "refused before its rows are written: {sql}");
}

/// Verifies: [DESIGN] RULES.md D57, D2940. A following database holds its
/// primary's rows. Its primary commits another, given the row id the
/// following database would give next. A session of the following
/// database inserting a row is refused (SQLCODE -917) before its row is
/// written, so no replay can run while it is in the table. Given the log
/// then, it holds exactly its primary's rows.
#[test]
fn a_following_database_refuses_a_row_change_before_its_row_is_written() {
    let log = Arc::new(MemoryLog::new());
    let primary = primary(&log);
    let db = following(&log);
    let holds = last(&log);
    let s = primary.session("APP");
    exec(&s, "INSERT INTO T VALUES (3, 'three')").unwrap();
    s.commit().unwrap();
    let replayed = given_as_logged(&db, &log, holds);
    let refused = exec(&db.session("APP"), "INSERT INTO T VALUES (7, 'seven')").err();
    assert_eq!(refused, Some(Code::TransactionState));
    let answered = replayed.borrow_mut().take().map(|r| r.map_err(|e| e.code));
    assert!(answered.is_none_or(|r| r.is_ok()), "a replay as the row was in the table: {answered:?}");
    assert!(on_row_logged(None).is_some(), "the change is refused before its row is written");
    give(&db, &log, holds, last(&log));
    assert_eq!(shown(&db), shown(&primary));
}

/// Verifies: [DESIGN] RULES.md D57, D2940. Each way a session of a
/// following database writes a table's rows is refused (SQLCODE -917)
/// before a row is written. That is an UPDATE, a DELETE, a MERGE, a
/// TRUNCATE TABLE, an INSERT of rows together and of a query's rows, and an
/// INSERT of a large object. It holds its primary's rows after.
#[test]
fn every_row_change_of_a_following_database_is_refused_before_its_rows_are_written() {
    let log = Arc::new(MemoryLog::new());
    let primary = primary_of_more(&log);
    let db = following(&log);
    for sql in [
        "UPDATE T SET V = 'x' WHERE K = 1",
        "DELETE FROM T WHERE K = 2",
        "MERGE INTO T USING (VALUES (1)) AS S (K) ON T.K = S.K WHEN MATCHED THEN UPDATE SET V = 'm'",
        "TRUNCATE TABLE T",
        "INSERT INTO T VALUES (7, 'seven'), (8, 'eight'), (9, 'nine')",
        "INSERT INTO T SELECT K + 10, V FROM T",
        "INSERT INTO B VALUES (5, 'a large object')",
    ] {
        refused_unwritten(&db, sql);
    }
    assert_eq!((shown(&db), shown_of(&db, "B")), (shown(&primary), shown_of(&primary, "B")));
}

/// Verifies: [DESIGN] RULES.md D57, D2940. A following database refuses
/// (SQLCODE -917) a table made, an index made by its statement or by the
/// program's call, a schema made by the program's call, a table dropped
/// and a sequence's next value, before any is made or drawn.
#[test]
fn a_following_database_refuses_definitions_and_values_before_they_are_made() {
    let log = Arc::new(MemoryLog::new());
    let _primary = primary_of_more(&log);
    let db = following(&log);
    for sql in ["CREATE TABLE N (K INTEGER)", "CREATE INDEX T_K ON T (K)", "DROP TABLE B RESTRICT"] {
        refused_unwritten(&db, sql);
    }
    assert_eq!(db.create_index("T_K", "APP.T", &["K"], "btree").err().map(|e| e.code), Some(Code::TransactionState));
    let schema = db.schema("CREATE SCHEMA AUTHORIZATION N CREATE TABLE S (K INTEGER)");
    assert_eq!(schema.err().map(|e| e.code), Some(Code::TransactionState));
    assert_eq!(rows(&db.session("APP"), "SELECT NEXT VALUE FOR Q FROM T WHERE K = 1"), Err(Code::TransactionState));
}

/// Verifies: [DESIGN] RULES.md D57, D2940. A database promoted from
/// following, a sequence's value drawn so it holds more reserved, and then
/// deposed refuses a session's row change (SQLCODE -917) before its row
/// is written, and a next value though one is reserved. It holds the rows
/// it held.
#[test]
fn a_deposed_database_refuses_a_row_change_before_its_row_is_written() {
    let log = Arc::new(MemoryLog::new());
    let primary = primary_of_more(&log);
    let db = following(&log);
    drop(primary);
    db.promote(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    // Two drawn, so a block of more than one is reserved.
    assert!(rows(&db.session("APP"), "SELECT NEXT VALUE FOR Q FROM T").is_ok());
    let drawn = "SELECT NEXT VALUE FOR Q FROM T WHERE K = 1";
    let held = shown(&db);
    db.depose().unwrap();
    refused_unwritten(&db, "INSERT INTO T VALUES (7, 'seven')");
    refused_unwritten(&db, "UPDATE T SET V = 'x' WHERE K = 1");
    assert_eq!(rows(&db.session("APP"), drawn), Err(Code::TransactionState), "a value reserved is not given");
    assert_eq!(shown(&db), held);
}
