//! A replica's database created in its directory to follow, opened again
//! in place while its disk is full (RULES.md D57, D1429). A try that fails
//! part way gives its files up. The database is then tried again, and
//! opened again once the disk has room, as one opened from files it held
//! before is. Meanwhile it refuses logins as being opened again.
//! A database retired, its replica leaving, refuses statements as removed
//! and still exports its state.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, LogStorage, OpenOptions, OpenedLog, Standby, StorePlace};
use turborel::error::{Code, Result, SqlState};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::Value;

use crate::common::{Scratch, exec, rows};
use crate::faults::{Faults, FaultyFs, Op, Rule};

/// A log storage giving one log, as a replica's driver gives its own.
struct Given(Arc<MemoryLog>);

impl LogStorage for Given {
    fn name(&self) -> &'static str {
        "given"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        Ok(Some(OpenedLog { log: Arc::clone(&self.0) as Arc<dyn Log>, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(Arc::clone(&self.0) as Arc<dyn Log>)
    }
}

/// A primary logging to `log`, T holding rows 1 and 2.
fn primary(log: &Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_log(Arc::clone(log) as Arc<dyn Log>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    committed(&db, &["INSERT INTO T VALUES (1)", "INSERT INTO T VALUES (2)"]);
    db
}

/// Runs each of `statements` in a session of APP, committing after each.
fn committed(db: &Database, statements: &[&str]) {
    let s = db.session("APP");
    for sql in statements {
        exec(&s, sql).unwrap();
        s.commit().unwrap();
    }
}

/// A database created in `dir` of a faulty file system to follow `log`,
/// given it whole, and the file system's faults.
fn created(dir: &Path, log: &Arc<MemoryLog>) -> (Database, Arc<Faults>) {
    let (fs, faults) = FaultyFs::with_faults();
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(&fs, dir, &OpenOptions::default()).unwrap();
    assert_eq!(holds, Lsn(0_u64), "created, it holds nothing");
    give(&db, log, holds);
    (db, faults)
}

/// The records of `log` after `holds`, given to `db`.
fn give(db: &Database, log: &MemoryLog, holds: Lsn) {
    let records: Vec<_> = log.read_from(Lsn(holds.0 + 1_u64)).collect();
    Standby::replay(db, &mut records.into_iter()).unwrap();
}

/// T's keys, as `db` shows them.
fn shown(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap()
}

/// Deposes `db` and opens it again while every write fails, twice, as a
/// full disk fails them. Each try fails of I/O, and logins are refused
/// as the database is being opened again.
fn reopened_while_full(db: &Database, faults: &Faults) {
    db.depose().unwrap();
    faults.inject(Rule::fail(Op::Write));
    for attempt in 0_u32..2_u32 {
        assert_eq!(db.reopen().err().map(|e| e.code), Some(Code::Io), "try {attempt}, the disk full");
        db.depose().unwrap();
        assert_eq!(db.login_service().unwrap_err().sqlstate(), SqlState::REOPENING, "being opened again");
    }
    faults.clear();
}

/// Verifies: [DESIGN] RULES.md D57, D1429. A database created in its
/// directory to follow, never opened from files it held before, is
/// opened again in place while its disk is full. Each try fails of I/O,
/// though the first gave its files up, and logins are refused meanwhile
/// (SQLSTATE 08T02). Once the disk has room it is opened again, follows
/// again what it was given, and takes logins. Regression test (R-TEST-7).
/// The second try was refused with SQLCODE -910, as of a database never
/// opened from its files, and every try after, so a replica whose disk
/// filled never served again until its node was started again.
#[test]
fn a_created_database_is_opened_again_once_its_disk_has_room() {
    let scratch = Scratch::new("following-disk-full");
    let log = Arc::new(MemoryLog::new());
    let primary = primary(&log);
    let (db, faults) = created(&scratch.path("db"), &log);
    assert_eq!(shown(&db), ["1", "2"]);
    reopened_while_full(&db, &faults);

    let holds = db.reopen().unwrap();
    committed(&primary, &["INSERT INTO T VALUES (3)"]);
    give(&db, &log, holds);
    db.login_service().unwrap();
    assert_eq!(shown(&db), ["1", "2", "3"], "it follows again");
}

/// Verifies: [DESIGN] RULES.md D57. A database whose try to open it again
/// in place failed part way, its disk full, closes, though it holds no
/// files. Opened from its directory again to follow, it recovers what it
/// held. Regression test (R-TEST-7). Its close was refused with SQLCODE
/// -910, as of a database never opened from its files.
#[test]
fn a_database_whose_opening_again_failed_closes() {
    let scratch = Scratch::new("following-disk-full-close");
    let log = Arc::new(MemoryLog::new());
    let _primary = primary(&log);
    let (db, faults) = created(&scratch.path("db"), &log);
    reopened_while_full(&db, &faults);
    db.close().unwrap();
    drop(db);

    let (fs, _) = FaultyFs::with_faults();
    let again = Database::new();
    again.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    again.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    let holds = again.open_following(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    give(&again, &log, holds);
    assert_eq!(shown(&again), ["1", "2"]);
}

/// Verifies: [DESIGN] RULES.md D57. A database whose replica was removed
/// from its group, retired, is deposed and opened again in place while
/// its disk is full. Each try fails, and once the disk has room it is
/// opened again, retired still, refusing a read (SQLCODE -917).
/// Regression test (R-TEST-7). Its retirement was the hold of the service
/// ended. Deposed before it was opened again, or begun again by a try
/// that failed, it lost it and served reads as a member's.
#[test]
fn a_retired_database_stays_retired_through_a_failed_opening_again() {
    let scratch = Scratch::new("following-disk-full-retired");
    let log = Arc::new(MemoryLog::new());
    let _primary = primary(&log);
    let (db, faults) = created(&scratch.path("db"), &log);
    Standby::retire(&db).unwrap();
    reopened_while_full(&db, &faults);
    db.reopen().unwrap();
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T").err(), Some(Code::TransactionState), "retired still");
}

/// Verifies: [DESIGN] RULES.md D3330, D3331, D57. A following database,
/// its replica leaving the group, is retired as it begins leaving. It
/// refuses a read with SQLCODE -917 and SQLSTATE TBR04, apart from a
/// following one's refusal of a change, SQLSTATE 25000, so a client tells
/// a member removed from a backup. Retired, it still exports its state,
/// which a new member's database installs, holding every row, as the
/// member leaving answers the new members until they are normal.
#[test]
fn a_retired_database_refuses_statements_as_removed_and_still_exports() {
    let scratch = Scratch::new("following-retired-export");
    let log = Arc::new(MemoryLog::new());
    let _primary = primary(&log);
    let (backup, _) = created(&scratch.path("backup"), &log);
    let change = backup.session("APP").run("INSERT INTO T VALUES (3)").err().map(|e| (e.code, e.sqlstate()));
    assert_eq!(change, Some((Code::TransactionState, SqlState::INVALID_TRANSACTION_STATE)), "a backup's refusal");
    let (leaving, _) = created(&scratch.path("leaving"), &log);
    leaving.checkpoint().unwrap();
    Standby::retire(&leaving).unwrap();
    let read = leaving.session("APP").run("SELECT K FROM T").err().map(|e| (e.code, e.sqlstate()));
    assert_eq!(read, Some((Code::TransactionState, SqlState::REMOVED)), "a member removed refuses even a read");

    let (fs, _) = FaultyFs::with_faults();
    let joining = Database::new();
    joining.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    joining.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    joining.open_following(&fs, &scratch.path("joining"), &OpenOptions::default()).unwrap();
    let holds = Standby::import(&joining, leaving.export().unwrap()).unwrap();
    give(&joining, &log, holds);
    assert_eq!(shown(&joining), ["1", "2"], "the new member holds every row");
}
