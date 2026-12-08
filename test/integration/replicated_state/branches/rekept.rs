//! \[EXTENSION\] A branch kept again whose new prepare record could not be
//! written or synced (RULES.md D4239). A branch prepared on a database
//! that logs to a log refusing, while it is told to, to append a prepare
//! record or to sync after one, is recovered from that log. Keeping it
//! again fails, and the log still holds it prepared, so the next recovery
//! keeps it again, once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::db::Database;
use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::threads::JobPolicy;

use crate::common::{exec, rows};

/// The kind byte of a prepare record, after the version byte.
const PREPARED: u8 = 37;

/// A log in memory that refuses to append a prepare record while
/// `refusing` is set, and fails every sync once a prepare record was
/// appended while `unsyncing` is.
#[derive(Default)]
struct Faulty {
    log: MemoryLog,
    refusing: AtomicBool,
    unsyncing: AtomicBool,
    failing: AtomicBool,
}

impl Log for Faulty {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let prepare = record.get(1) == Some(&PREPARED);
        if self.refusing.load(Ordering::SeqCst) && prepare {
            return Err(SqlError::new(Code::Connection, "injected: the member is down"));
        }
        if self.unsyncing.load(Ordering::SeqCst) && prepare {
            self.failing.store(true, Ordering::SeqCst);
        }
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Connection, "injected: the sync is in doubt"));
        }
        self.log.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.log.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.log.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.log.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.log.bytes_between(from, to)
    }
}

/// A database logging to `log` with T (K, V) and row 1 committed, and a
/// branch named `kept` prepared that inserted row 4.
fn prepared(log: &Arc<Faulty>) -> Database {
    let db = Database::new();
    db.set_log(Arc::clone(log) as Arc<dyn Log>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    s.commit().unwrap();
    let s = db.session("APP");
    exec(&s, "INSERT INTO T VALUES (4, 40)").unwrap();
    s.prepare_branch(b"kept", 5, &[]).unwrap();
    db
}

/// A database recovered from `log`, its outcomes asked only as a test
/// runs the job.
fn recovered(log: &Arc<Faulty>) -> Result<Database> {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual)?;
    db.recover(Arc::clone(log) as Arc<dyn Log>)?;
    Ok(db)
}

/// Checks `db` holds the branch `kept` prepared once, and that it commits
/// its row once.
fn kept_once(db: &Database) {
    assert_eq!(db.prepared_branches().len(), 1, "the branch is kept again once");
    db.commit_branch(b"kept", 6).unwrap();
    assert_eq!(rows(&db.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap(), ["1,10", "4,40"]);
}

/// Verifies: [EXTENSION] RULES.md D4239, D3776. A branch kept again whose
/// new prepare record the log refused stays prepared in the log, so the
/// next recovery keeps it again and it commits its row. Regression test
/// (R-TEST-7): the old transaction's abort record was appended first, so
/// the refusal left the branch ended in the log, and a committed
/// transaction's rows on that range were lost.
#[test]
fn a_branch_whose_prepare_again_was_refused_is_kept_again_next_time() {
    let log = Arc::new(Faulty::default());
    let first = prepared(&log);
    log.refusing.store(true, Ordering::SeqCst);
    assert!(recovered(&log).is_err(), "keeping the branch again fails");
    log.refusing.store(false, Ordering::SeqCst);
    kept_once(&recovered(&log).unwrap());
    drop(first);
}

/// Verifies: [EXTENSION] RULES.md D4239, D3776. A branch kept again whose
/// new prepare record was appended but failed to sync is prepared twice
/// in the log, under its old transaction and its new one. The next
/// recovery keeps it once, from the later, and it commits its row once.
#[test]
fn a_branch_prepared_twice_in_the_log_is_kept_again_once() {
    let log = Arc::new(Faulty::default());
    let first = prepared(&log);
    log.unsyncing.store(true, Ordering::SeqCst);
    assert!(recovered(&log).is_err(), "keeping the branch again fails");
    log.unsyncing.store(false, Ordering::SeqCst);
    log.failing.store(false, Ordering::SeqCst);
    kept_once(&recovered(&log).unwrap());
    drop(first);
}
