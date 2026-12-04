//! An abort record its log refuses as a connection lost, as a replica
//! takes no record between its views or epochs (RULES.md D1618, D2938).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::{Log, Lsn, MemoryLog};
use crate::txn::{LockWait, Origin, Reading, Transactions, UndoSpace};

/// A log in memory that refuses each record as a connection lost while
/// `refusing` is set.
#[derive(Default)]
struct Between {
    records: MemoryLog,
    refusing: AtomicBool,
}

impl Log for Between {
    fn capabilities(&self) -> crate::log::LogCapabilities {
        self.records.capabilities()
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        if self.refusing.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Connection, "[TOOL] the replica takes no record now").with_state(SqlState::CONNECTION_FAILURE));
        }
        self.records.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.records.sync(through)
    }
    fn read_from(&self, from: Lsn) -> crate::log::Records<'_> {
        self.records.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.records.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.records.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.records.bytes_between(from, to)
    }
}

/// Verifies: [DESIGN] RULES.md D2938, D1618, D1501. A transaction with no
/// record in the log, whose commit timestamp a follower may wait on, has
/// the abort record naming it refused as a connection lost. The database
/// goes on taking changes. A transaction whose records reached the log,
/// its abort refused so as it rolls back, stops the database's changes,
/// refused as that connection lost (SQLSTATE 08006). Regression test
/// (R-TEST-7). The first stopped the changes too, so a primary whose
/// replica changed its epoch with no change of its database halted.
#[test]
fn an_abort_refused_between_epochs_stops_changes_only_for_records_left_open() {
    let shared = Arc::new(Transactions::default());
    let log = Arc::new(Between::default());
    let logged: Arc<dyn Log> = log.clone();
    let origin = Arc::new(Origin::new(&shared, Some(&logged), UndoSpace::default()));
    let begin = || origin.begin((LockWait::NoWait, Reading::Serializable, Arc::default()));
    let (empty, writer) = (begin(), begin());
    writer.log_change(crate::log::record::Change::Abort { at: 0 }).unwrap();
    shared.write_held().unwrap();
    log.refusing.store(true, Ordering::SeqCst);
    let committing = shared.commit_timestamp();
    empty.cover_unrecorded(committing.at);
    drop(committing);
    shared.taking_changes().unwrap();
    drop(shared.rollback(&writer));
    let stopped = shared.taking_changes().unwrap_err();
    assert_eq!(stopped.sqlstate(), SqlState::CONNECTION_FAILURE, "{stopped}");
}
