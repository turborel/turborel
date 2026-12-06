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
//!
//! \[DESIGN\] A database opened again in place, once its log failed,
//! ends its service and opens its files again on the same handle, and so
//! on the same registry (RULES.md D3820). A session or job of the service
//! ended may still hold the old log and data file, and the log a write it
//! holds in memory, which would reach the file over what the new service
//! wrote. So the files of the service ended open then are fenced alone
//! (`Registry::fence_open`), each changed no more, while those opened
//! after are changed as ever (RULES.md D3821).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{PoisonError, RwLock};

use super::{FileKind, Handle, Registry};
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

    /// \[DESIGN\] Takes every file open now as synced, so closing it syncs
    /// nothing, as a crash leaves it (RULES.md D3823). A write a failed sync
    /// of the log left is so never made durable by a later sync, which the
    /// system may grant though the write was lost (D25).
    pub(crate) fn forget_unsynced(&self) {
        for handle in self.locked().values().filter_map(std::sync::Weak::upgrade) {
            handle.dirty.store(false, Ordering::Release);
        }
    }

    /// \[DESIGN\] Fences each file open now whose kind `of` names, as the
    /// module says (RULES.md D3821). Each is changed no more; a file opened
    /// after is not fenced.
    pub(crate) fn fence_open(&self, of: impl Fn(FileKind) -> bool) {
        let handles: Vec<std::sync::Arc<Handle>> = self.locked().values().filter_map(std::sync::Weak::upgrade).collect();
        for handle in handles.iter().filter(|h| of(FileKind::of(&h.path))) {
            handle.ended.store(true, Ordering::Release);
        }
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

impl Handle {
    /// Refuses a change of the file once its service ended in place
    /// (RULES.md D3821), or once its registry's fence refuses one.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 once its service ended; as `Registry::fenced`.
    pub(super) fn fenced(&self) -> Result<()> {
        if self.ended.load(Ordering::Acquire) {
            let why = "the service that opened it ended as the database was opened again in place, so it changes it no more";
            return Err(SqlError::new(Code::Io, format!("[DESIGN] RULES.md D3821: {} is not changed: {why}", self.path.display())));
        }
        self.registry.fenced(&self.path)
    }
}

// Unit tests of the fence of a service's files ended in place (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
