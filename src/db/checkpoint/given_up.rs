//! \[DESIGN\] A database closed without a checkpoint, its files left as a
//! crash would leave them (RULES.md D3823). Its next open recovers it from
//! its log. A database whose log failed is closed so, as no checkpoint
//! could claim what its log may have lost (D25), and so is one a program
//! gives up on after its close failed, as a server does. Either way its
//! files are closed unsynced, as a crash leaves them, and its directory's
//! lock given up, so the next opener finds it free, whoever still holds the
//! handle.

use std::sync::PoisonError;

use super::super::files::DatabaseFiles;
use super::super::{Database, State};
use crate::error::Result;

impl Database {
    /// \[DESIGN\] Closes the database without a checkpoint, as the
    /// module's documentation tells (RULES.md D3823). The commits left
    /// waiting for a sync of the log (LOG.COMMIT_SYNC OFF) are synced
    /// first, if its log takes it. Every call after is refused, and opened
    /// again from its directory it recovers. One never opened from its
    /// files is marked closed alone.
    ///
    /// \[DESIGN\] It gives the directory's lock up whatever state the
    /// database is in (RULES.md D3826). Of one closed already, or left half
    /// closed by a close that failed, it gives up the lock if anything left
    /// it held. Asked within a checkpoint, whose turn it cannot take, it
    /// closes all the same, syncing nothing.
    ///
    /// # Errors
    ///
    /// None but a poisoned lock of its files, which it gives up all the
    /// same.
    pub fn close_without_checkpoint(&self) -> Result<()> {
        self.background_closing();
        let Some(files) = self.files()? else {
            self.mark_closed();
            return Ok(());
        };
        let turn = files.checkpointer.taking.take("a checkpoint");
        let Ok(current) = self.snapshot() else {
            // Closed already: another may open it now, whatever held it.
            give_up_lock(&files);
            return Ok(());
        };
        if turn.is_ok()
            && let Some((log, through)) = current.tx.take_unsynced()
        {
            // A failure stops its changes, and the close goes on as a
            // crash would, which loses those commits too.
            let _ = current.tx.sync(&*log, through);
        }
        self.close_as_left(&files, &current);
        Ok(())
    }

    /// Marks it closed, closes every file of `current`, none synced, and
    /// gives up the lock of `files`' directory, with no checkpoint.
    pub(super) fn close_as_left(&self, files: &DatabaseFiles, current: &State) {
        self.mark_closed();
        current.files.forget_unsynced();
        self.close_every_file(current);
        give_up_lock(files);
    }
}

/// Gives up the lock of `files`' directory, so another may open it now,
/// though a thread that panicked holding the lock's slot poisoned it, as
/// the slot holds the lock or none, whole (RULES.md D3826).
fn give_up_lock(files: &DatabaseFiles) {
    drop(files.held.lock().unwrap_or_else(PoisonError::into_inner).take());
}
