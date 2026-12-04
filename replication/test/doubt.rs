//! A primary's commit whose journal write failed after the record may have
//! reached the journal is answered in doubt, never rolled back, as the
//! record may commit in the view after (RULES.md D3401).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::record::{Change, Record};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::value::types::TypeRegistry;
use turborel_test_support::database::rows;

use crate::restart::{alone, run_until};

/// The bytes before a database's record in a journal's entry of it: the
/// entry's kind, its position and whether it is marked
/// (`replication/src/journal.rs`).
const ENTRY_HEAD: usize = 10;

/// The kind of a journal's entry holding a record.
const RECORD_ENTRY: u8 = 1;

/// A journal's log over a memory log that, armed, stores the next entry
/// holding a database's commit record and then fails its append, as a
/// write fails after its bytes were queued.
struct Torn {
    inner: MemoryLog,
    armed: AtomicBool,
}

/// Whether the journal's `entry` holds a database's commit record.
fn holds_commit(entry: &[u8]) -> bool {
    let record = entry.get(ENTRY_HEAD..).filter(|_| entry.first() == Some(&RECORD_ENTRY));
    record.and_then(|r| Record::decode(r, &TypeRegistry::default()).ok()).is_some_and(|r| matches!(r.change, Change::Commit { .. }))
}

impl Log for Torn {
    fn capabilities(&self) -> LogCapabilities {
        self.inner.capabilities()
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let at = self.inner.append(record)?;
        if holds_commit(record) && self.armed.swap(false, Ordering::SeqCst) {
            return Err(SqlError::new(Code::Io, "injected: the write failed after its bytes were queued"));
        }
        Ok(at)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.inner.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.inner.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.inner.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.inner.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.inner.bytes_between(from, to)
    }
}

/// Verifies: [EXTENSION] RULES.md D3401, D25, D1429. A primary's commit
/// whose journal write failed after the commit record was queued in its
/// journal is answered in doubt, SQLSTATE 08007. The replica is started
/// again from its journal, which holds the record, and the view it then
/// serves commits it, so its database holds the row.
///
/// Regression test (R-TEST-7). The driver answered the append failed, so
/// the database told the client the transaction rolled back (SQLSTATE
/// 40000) while the group committed it.
#[test]
fn a_commit_whose_journal_write_failed_part_way_is_in_doubt() {
    let torn = Arc::new(Torn { inner: MemoryLog::new(), armed: AtomicBool::new(false) });
    let log: Arc<dyn Log> = Arc::clone(&torn) as Arc<dyn Log>;
    let (driver, db, job) = alone(&log, None);
    assert!(run_until(&db, job, &|| driver.serving().is_some()), "it serves");
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();

    torn.armed.store(true, Ordering::SeqCst);
    s.run("INSERT INTO T VALUES (2)").unwrap();
    let told = s.commit().unwrap_err();
    assert!(!torn.armed.load(Ordering::SeqCst), "the commit record's write failed");
    drop(s);

    assert!(run_until(&db, job, &|| driver.serving().is_some() && driver.failed().is_none()), "started again, it serves");
    let again = db.session("APP");
    assert_eq!(rows(&again, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"], "the view after commits the record");
    assert_eq!((told.code, told.sqlstate()), (Code::InDoubt, SqlState::TRANSACTION_RESOLUTION_UNKNOWN), "{told}");
}
