//! A log in memory whose syncs wait while it is held, so a test knows a
//! commit's sync is under way, and not yet done, without timing it. Its
//! syncs fail, or its prepare records are refused, as a test tells it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};

/// How long `until_syncing` waits for a sync to begin before it fails
/// the test: a statement's thread reaches its sync at once but for its
/// scheduling, so one that has not in ten seconds never will.
const BEGUN_WITHIN: Duration = Duration::from_secs(10);

/// A log in memory, its syncs held back while `hold` is in force and
/// failing while `failing` is set.
#[derive(Default)]
pub struct HeldLog {
    log: MemoryLog,
    /// Whether syncs are held back, and how many have begun since `hold`.
    state: Mutex<(bool, usize)>,
    turn: Condvar,
    pub failing: AtomicBool,
    /// Whether a prepare record's append is refused, as a log whose member
    /// is down refuses it, the log going on to take every other record.
    pub refusing_prepare: AtomicBool,
}

/// The kind byte of a prepare record, after the version byte.
const PREPARED: u8 = 37;

impl HeldLog {
    /// Holds back every sync from now until `release`, counting the syncs
    /// begun from now.
    pub fn hold(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = (true, 0);
    }

    /// Lets every sync held back, and every later one, go on.
    pub fn release(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0 = false;
        self.turn.notify_all();
    }

    /// Returns once `n` syncs have begun since `hold`.
    pub fn until_syncing(&self, n: usize) {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, waited) = self.turn.wait_timeout_while(state, BEGUN_WITHIN, |s| s.1 < n).unwrap_or_else(PoisonError::into_inner);
        assert!(!waited.timed_out(), "{n} syncs never began, {} did", state.1);
    }
}

impl Log for HeldLog {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        if self.refusing_prepare.load(Ordering::SeqCst) && record.get(1) == Some(&PREPARED) {
            return Err(SqlError::new(Code::Connection, "injected: the member is down"));
        }
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.1 = state.1.saturating_add(1);
        self.turn.notify_all();
        drop(self.turn.wait_while(state, |s| s.0).unwrap_or_else(PoisonError::into_inner));
        if self.failing.load(Ordering::SeqCst) {
            return Err(SqlError::new(Code::Io, "injected: the log cannot sync"));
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
