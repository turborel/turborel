//! \[DESIGN\] When a commit is durable, and what waits for it (RULES.md
//! D25, D441). A commit makes its rows committed and releases its locks
//! before its commit record is synced, so a row's next writer goes on at
//! once. Snapshots read at the durable timestamp (`clock.rs`), so no reader
//! sees a commit a crash could lose. A transaction learns of a commit not
//! yet durable only where it reads past its snapshot. That is a READ
//! COMMITTED write over the newest committed version, a uniqueness or
//! referential check of the newest state, or a refusal (SQLCODE -911) a
//! newer commit caused. Each marks the commit it read (`Txn::depend`), and the
//! transaction tells its session nothing until that commit is durable
//! (`Txn::replied`). A failed sync turns the answer into SQLCODE -922.

use std::sync::atomic::Ordering;

use super::{Timestamp, Transactions, Txn};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::threads::{self, WaitKind};

/// A commit under way, holding its timestamp. Until it is dropped, no
/// snapshot counts commits at or after its timestamp as ended.
pub(crate) struct Committing<'a> {
    shared: &'a Transactions,
    /// Its commit timestamp.
    pub(crate) at: Timestamp,
    /// Whether its commit record is synced after it ends, and the sync then
    /// marks it durable. Otherwise it is durable as it ends.
    syncing: bool,
}

impl Committing<'_> {
    /// Its commit record is synced once it has ended, or it is in doubt. So
    /// it is not durable as it ends.
    pub(super) fn syncs(&mut self) {
        self.syncing = true;
    }
}

impl Drop for Committing<'_> {
    fn drop(&mut self) {
        self.shared.clock.end_commit(self.at);
        if !self.syncing {
            self.shared.clock.end_syncs(std::iter::once(self.at));
        }
    }
}

/// SQLCODE -922. What the session would be told rests on a commit a failed
/// sync may have lost.
fn in_doubt() -> SqlError {
    SqlError::new(
        Code::InDoubt,
        "[DESIGN] a sync of the log failed before a commit this rests on was durable, so whether it holds is known only once the database is opened again and recovered from its log",
    )
    .with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN)
}

/// The failure of a commit whose record's write failed of `e`, as
/// `refused` words a commit rolled back. One answered in doubt (SQLCODE
/// -922), as a replica's log answers a journal write that failed after it
/// may have queued the record's bytes, is SQLCODE -922 too, never rolled
/// back, as the record may stand (RULES.md D3401). Its changes are undone
/// here, and recovery from the log tells whether it committed.
pub(super) fn commit_unwritten(e: &SqlError, refused: impl FnOnce(String) -> SqlError) -> SqlError {
    if e.code != Code::InDoubt {
        return refused(format!("the commit record could not be written: {}", e.described()));
    }
    SqlError::new(
        Code::InDoubt,
        format!(
            "[DESIGN] RULES.md D3401: the commit record may stand in the log though its write failed, so whether the transaction committed is known only once the database is opened again and recovered from its log: {}",
            e.described()
        ),
    )
    .with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN)
}

impl Transactions {
    /// \[DESIGN\] `appended`, a log's answer to an append of a
    /// transaction's records or a definition. One in doubt (SQLCODE -922)
    /// may have stored the record, so the database takes no change from
    /// then on and no commit is durable, as after a failed sync, until it
    /// is opened again and recovered from what its log holds (RULES.md
    /// D3401, D25).
    ///
    /// # Errors
    ///
    /// `appended`'s.
    pub(crate) fn appended<T>(&self, appended: Result<T>) -> Result<T> {
        appended.inspect_err(|e| {
            if e.code == Code::InDoubt {
                self.stop_changes(e);
            }
        })
    }

    /// A commit timestamp, later than every one given out before, held
    /// until the commit ends.
    pub(super) fn commit_timestamp(&self) -> Committing<'_> {
        Committing { shared: self, at: self.clock.take_commit(), syncing: false }
    }

    /// Returns once every commit up to `at` is durable, so a snapshot
    /// taken after counts it. A wait for another transaction's sync is
    /// told the thread's host, as one for a lock is, so a server's waiter
    /// keeps no worker from the transaction it waits for (RULES.md D3832).
    /// A commit already durable is no wait, and tells nothing.
    ///
    /// # Errors
    ///
    /// SQLCODE -922 if a failed sync halted the durable timestamp first.
    pub(super) fn wait_durable(&self, at: Timestamp) -> Result<()> {
        let durable = self.clock.durable() >= at || threads::waiting(WaitKind::Sync, || self.clock.wait_durable(at));
        if durable { Ok(()) } else { Err(in_doubt()) }
    }
}

impl Txn {
    /// It read a version committed at `at` past its snapshot. Nothing it
    /// tells its session goes out before that commit is durable.
    pub(crate) fn depend(&self, at: Timestamp) {
        if at > self.origin.shared.clock.durable() {
            self.depends.fetch_max(at, Ordering::SeqCst);
        }
    }

    /// `result`, told to its session once every commit it depends on is
    /// durable.
    ///
    /// # Errors
    ///
    /// `result`'s. SQLCODE -922 in its place if a failed sync halted the
    /// durable timestamp before it reached them.
    pub(crate) fn replied<T>(&self, result: Result<T>) -> Result<T> {
        let at = self.depends.load(Ordering::SeqCst);
        if at == 0 {
            return result;
        }
        // [DESIGN] RULES.md D520. It is shown waiting for I/O meanwhile.
        self.stop.activity().waits_for_io();
        let durable = self.origin.shared.wait_durable(at);
        self.stop.activity().woke();
        durable.and(result)
    }
}

/// \[DESIGN\] A page written back takes the latest commit timestamp as its
/// version, so it is no older than any commit whose change it may hold
/// (`disk/pager/version.rs`, RULES.md D1642).
impl crate::disk::pager::PageClock for Transactions {
    fn page_version(&self) -> u64 {
        self.clock.latest_commit()
    }
}
