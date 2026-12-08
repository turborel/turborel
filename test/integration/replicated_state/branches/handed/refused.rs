//! \[EXTENSION\] A hand-off's branch on the range taking the keys, told to
//! roll back while its log refuses the abort record, stays prepared and in
//! doubt, holding the keys' rows, rather than ending (RULES.md D4304).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::span::TxnState;
use turborel::span::wire::PREPARE;

use super::{ranges_over, run};

/// The kind byte of a commit record, after the version byte.
const COMMIT: u8 = 4;
/// The kind byte of an abort record.
const ABORT: u8 = 5;

/// A log in memory refusing to append the records of kind `kind` while
/// `refusing` is set, as one whose members are down does.
struct Refusing {
    log: MemoryLog,
    kind: u8,
    refusing: AtomicBool,
}

impl Refusing {
    fn of(kind: u8) -> Arc<Refusing> {
        Arc::new(Refusing { log: MemoryLog::new(), kind, refusing: AtomicBool::new(false) })
    }
}

impl Log for Refusing {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        if self.refusing.load(Ordering::SeqCst) && record.get(1) == Some(&self.kind) {
            return Err(SqlError::new(Code::Connection, "injected: the member is down"));
        }
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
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

/// Verifies: [EXTENSION] RULES.md D4304, D4235, D3789. A split of range 1
/// into range 2 whose commit record range 1 refuses, once range 2's
/// branch is told to prepare, rolls back, and range 2, refusing its abort
/// record, keeps the branch prepared, shown rolled back nowhere, its
/// rollback asked again answered in doubt, and takes no change.
/// Regression test (R-TEST-7): a branch's rollback ended it and let its
/// locks go before its abort record was in the log.
#[test]
fn a_hand_off_branch_whose_abort_is_refused_stays_prepared() {
    let (source, target) = (Refusing::of(COMMIT), Refusing::of(ABORT));
    let logs: Vec<Arc<dyn Log>> = vec![Arc::<Refusing>::clone(&source), Arc::<Refusing>::clone(&target)];
    let (dbs, views) = ranges_over(logs);
    let refusing = (Arc::clone(&source), Arc::clone(&target));
    views[0].before_sending(vec![PREPARE], move || {
        refusing.0.refusing.store(true, Ordering::SeqCst);
        refusing.1.refusing.store(true, Ordering::SeqCst);
    });
    assert!(run(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2").is_err(), "its commit record refused");
    let kept = dbs[1].prepared_branches();
    assert_eq!(kept.len(), 1, "range 2 keeps the hand-off's branch prepared");
    let shown = dbs[1].transactions_over_ranges();
    assert!(shown.iter().all(|t| t.state != TxnState::RolledBack), "shown rolled back nowhere: {shown:?}");
    assert_eq!(dbs[1].rollback_branch(&kept[0].name).map_err(|e| e.code), Err(Code::InDoubt), "asked again, still in doubt");
    assert_eq!(dbs[1].prepared_branches().len(), 1);
}
