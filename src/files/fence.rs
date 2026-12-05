//! \[DESIGN\] The fence of a database's files (RULES.md D56). The lock of
//! its directory keeps every other opener out while a database runs, but
//! a file system may give a lock to another opener while its holder still
//! runs, as one gives a crashed process's locks up, or the tests' does.
//! Then the first database's sessions and jobs still hold its log and
//! files, and a session ended would commit at the log's old end, over
//! what the second wrote. So before each write, change of size, sync,
//! creation or removal of a file, the file manager asks whether the
//! database still holds its lock, and from the first time it does not,
//! or once the database has closed, refuses every one (SQLCODE -915, or
//! -910 once closed, as a file opened then is refused).
//! The transactions such a database ends are undone in memory only, and
//! its log and files are left as the next opener has them.
//!
//! \[EXTENSION\] A lock of a store's file system is a claim of the space
//! of the database's directory (RULES.md D1534). Its cache still holds
//! what the database read, so a claim lost would leave reads served of a
//! state the newer opener has moved past. So once a claim is found lost,
//! by a change refused, a sync failed, or the database's fence check
//! (RULES.md D3540), it is noted, the `fenced` event is told once, and the
//! database refuses every statement from then on, reads too, with SQLSTATE
//! TBS01 (RULES.md D3541). A lock of a directory keeps its old meaning.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{PoisonError, RwLock};

use super::Registry;
use crate::diagnostics::Event;
use crate::disk::io::Holding;
use crate::error::{Code, Result, SqlError, SqlState};

/// \[DESIGN\] The lock a registry's database holds, as the module says.
#[derive(Default)]
pub(super) struct Claim {
    /// Whether it is still held, of a lock another opener may take.
    holding: RwLock<Option<Holding>>,
    /// Whether it is a claim of a store's space.
    of_store: AtomicBool,
    /// Whether that claim was found lost.
    lost: AtomicBool,
}

impl Registry {
    /// Keeps the test of whether the database still holds its directory's
    /// lock, of a lock another opener may take, and whether that lock is a
    /// store's claim, `of_store`, not yet found lost.
    pub(super) fn hold(&self, holding: Option<Holding>, of_store: bool) {
        *self.lock.holding.write().unwrap_or_else(PoisonError::into_inner) = holding;
        self.lock.of_store.store(of_store, Ordering::Release);
        self.lock.lost.store(false, Ordering::Release);
    }

    /// Whether the lock was taken by another opener, as its test says now.
    fn taken(&self) -> bool {
        self.lock.holding.read().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|held| !held())
    }

    /// Refuses a change to `path` once the database is closed, or its
    /// lock was taken by another opener, which it never gets back.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; -915 if its lock was taken.
    pub(super) fn fenced(&self, path: &Path) -> Result<()> {
        if !self.fenced.load(Ordering::Acquire) {
            let lost = self.taken();
            if !lost && !self.shut.load(Ordering::Acquire) {
                return Ok(());
            }
            self.fenced.store(true, Ordering::Release);
            if lost {
                self.claim_found_lost();
            }
        }
        // Closed, as a file opened after `close_all` is refused; taken, as a
        // file the system no longer lets it have.
        let code = if self.shut.load(Ordering::Acquire) { Code::Api } else { Code::Io };
        let why = "its database is closed, or another opened its files since, so it changes them no more";
        Err(SqlError::new(code, format!("[DESIGN] RULES.md D56: {} is not changed: {why}", path.display())))
    }

    /// \[EXTENSION\] Notes a store's claim lost, telling `fenced` the first
    /// time (RULES.md D3541). A lock of a directory is no claim.
    fn claim_found_lost(&self) {
        if self.lock.of_store.load(Ordering::Acquire) && !self.lock.lost.swap(true, Ordering::AcqRel) {
            self.tell(&Event::Fenced);
        }
    }

    /// \[EXTENSION\] Whether the database still holds its lock, as its test
    /// says now. One taken fences its files, and a store's claim is noted
    /// lost, as the module says (RULES.md D3540, D3541).
    pub fn confirm_held(&self) -> bool {
        if !self.taken() {
            return true;
        }
        self.fenced.store(true, Ordering::Release);
        self.claim_found_lost();
        false
    }

    /// Asks whether the lock is still held after a sync failed, as a
    /// store's commit fails once another claimed its space (RULES.md
    /// D3541).
    pub(super) fn sync_failed(&self) {
        self.confirm_held();
    }

    /// \[EXTENSION\] Whether the database's store claim was found lost, so
    /// it serves nothing (RULES.md D3541). It reads one flag, as each
    /// statement asks.
    pub fn claim_lost(&self) -> bool {
        self.lock.lost.load(Ordering::Acquire)
    }

    /// \[EXTENSION\] Refuses a statement once the database's store claim
    /// was found lost (RULES.md D3541).
    ///
    /// # Errors
    ///
    /// SQLCODE -917, SQLSTATE TBS01, once it was. It is a removed member's
    /// SQLCODE (RULES.md D3331) with a state of its own, so a client tells
    /// it from any other and connects to the newer opener.
    pub fn refuse_if_claim_lost(&self) -> Result<()> {
        if !self.claim_lost() {
            return Ok(());
        }
        let why = "another opener claimed the database's store since, so this one serves nothing, not even a read, until it is stopped";
        Err(SqlError::new(Code::TransactionState, format!("[DESIGN] RULES.md D3541: {why}")).with_state(SqlState::FENCED))
    }

    /// \[EXTENSION\] Whether its lock is a claim of a store's space.
    pub fn holds_claim(&self) -> bool {
        self.lock.of_store.load(Ordering::Acquire)
    }

    /// \[EXTENSION\] Lets its files be opened and changed again after
    /// `close_all`, as a database closed in place is opened again on the
    /// same handle (`Database::regroup`, RULES.md D2931). The fence is
    /// raised again by the next change if the lock it is given then was
    /// taken.
    pub fn open_again(&self) {
        self.shut.store(false, Ordering::Release);
        self.fenced.store(false, Ordering::Release);
    }

    /// Whether the database is closed, or another opener took its lock, and
    /// so whether `fenced` refuses a change.
    pub fn is_fenced(&self) -> bool {
        self.fenced(Path::new(".")).is_err()
    }
}
