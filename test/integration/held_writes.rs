//! A row change a held database refuses, refused before its row is written
//! (RULES.md D57, D2940). A session of a database following its group's
//! log, or of one deposed as primary, is refused a change of a logged table
//! as SQLCODE -917. The refusal comes before the row reaches the table, so
//! a replay meanwhile never meets a version of a transaction that cannot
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

/// T's rows, as `db` shows them.
fn shown(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap()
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

/// Verifies: [DESIGN] RULES.md D57, D2940. A database promoted from
/// following and then deposed refuses a session's row change (SQLCODE
/// -917) before its row is written, and holds the rows it held.
#[test]
fn a_deposed_database_refuses_a_row_change_before_its_row_is_written() {
    let log = Arc::new(MemoryLog::new());
    let primary = primary(&log);
    let db = following(&log);
    drop(primary);
    db.promote(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    let held = shown(&db);
    db.depose().unwrap();
    assert!(on_row_logged(Some(Box::new(|| ()))).is_none());
    let refused = exec(&db.session("APP"), "INSERT INTO T VALUES (7, 'seven')").err();
    assert_eq!(refused, Some(Code::TransactionState));
    assert!(on_row_logged(None).is_some(), "the change is refused before its row is written");
    assert_eq!(shown(&db), held);
}
