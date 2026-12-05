//! \[EXTENSION\] The journal that acknowledges the commits of a database
//! on a store (RULES.md D3592 to D3595). With STORAGE.JOURNAL naming a
//! local directory, the store's file system keeps each space's journal
//! there (`disk/store/journal.rs`). The database's job `turborel-journal`
//! brings the store up to it each STORAGE.JOURNAL_FLUSH_MS, and at once
//! when the store asks, the journal holding STORAGE.JOURNAL_BYTES past it.
//! A close ends the journal, so the store alone then holds the database.
//!
//! A journal is given up only by name, before the database opens
//! (`Database::discard_journal`, `turboreld --discard-journal`). The open
//! then takes the newest manifest as it is, without the commits the
//! journal acknowledged since, and tells `journal_discarded`.

use std::time::Duration;

use super::Backups;
use crate::db::Database;
use crate::db::files::DatabaseFiles;
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError};
use crate::settings::{STORAGE_JOURNAL_BYTES, STORAGE_JOURNAL_FLUSH_MS};
use crate::sync::lock_builtin;

impl Backups {
    /// The id of the journal the next open gives up, if one was named.
    pub(in crate::db) fn journal_given_up(&self) -> Option<String> {
        lock_builtin(&self.discard).clone()
    }

    /// Whether a journal acknowledges the commits of the database open.
    pub(crate) fn journaling(&self) -> bool {
        let Some(files) = lock_builtin(&self.files).upgrade() else { return false };
        files.dir.0.versions().is_some_and(|versions| versions.journaling(&files.dir.1))
    }

    /// Brings the store up to the journal of the database open, its
    /// STORAGE.JOURNAL_BYTES `bytes` from now on.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the space is fenced, or the store cannot be written.
    fn flush_journal(&self, bytes: u64) -> Result<()> {
        let Some(files) = lock_builtin(&self.files).upgrade() else { return Ok(()) };
        let Some(versions) = files.dir.0.versions() else { return Ok(()) };
        versions.journal_bytes(bytes);
        versions.flush_journal(&files.dir.1)
    }
}

/// \[EXTENSION\] Ends the journal of `files`, as their database closes
/// (RULES.md D3595).
///
/// # Errors
///
/// SQLCODE -915 if the store cannot be written or the journal removed.
pub(in crate::db) fn end_journal(files: &DatabaseFiles) -> Result<()> {
    files.dir.0.versions().map_or(Ok(()), |versions| versions.end_journal(&files.dir.1))
}

impl Database {
    /// \[EXTENSION\] Gives up the store journal `id`, before the database
    /// opens (RULES.md D3594). The open then takes its space as the newest
    /// manifest holds it, though that manifest names the journal, so the
    /// commits the journal acknowledged since are lost. Nothing gives a
    /// journal up but this.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is open, or `id` is empty.
    pub fn discard_journal(&self, id: &str) -> Result<()> {
        if self.files()?.is_some() || id.trim().is_empty() {
            return Err(SqlError::new(Code::Api, "[EXTENSION] RULES.md D3594: a journal is given up by its id, before the database opens"));
        }
        *lock_builtin(&self.background().backups.discard) = Some(id.trim().to_owned());
        Ok(())
    }

    /// \[EXTENSION\] The journal job's round (RULES.md D3592). It brings
    /// the store up to the journal, and asks to again
    /// STORAGE.JOURNAL_FLUSH_MS later, while a journal acknowledges the
    /// database's commits.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; -915 if the space is fenced
    /// or the store cannot be written.
    pub(in crate::db) fn flush_journal(&self) -> Result<Option<Duration>> {
        let st = self.snapshot()?;
        let backups = &self.background().backups;
        if !backups.journaling() {
            return Ok(None);
        }
        backups.flush_journal(u64::try_from(st.settings.integer(STORAGE_JOURNAL_BYTES)).unwrap_or(u64::MAX))?;
        let period = u64::try_from(st.settings.integer(STORAGE_JOURNAL_FLUSH_MS)).unwrap_or(1);
        Ok(Some(Duration::from_millis(period)))
    }

    /// \[EXTENSION\] What the journal leaves due as the database opens
    /// (RULES.md D3592, D3594). A journal given up is told. A journal that
    /// acknowledges its commits has the store ask for a flush once it is
    /// full, and the flushes begin.
    pub(in crate::db) fn journal_at_open(&self) {
        let Some(files) = lock_builtin(&self.background().backups.files).upgrade() else { return };
        let Some(versions) = files.dir.0.versions() else { return };
        if let Some(journal) = versions.discarded(&files.dir.1) {
            self.emit(&Event::JournalDiscarded { journal });
        }
        if !versions.journaling(&files.dir.1) {
            return;
        }
        let weak = self.downgrade();
        versions.wake_journal(std::sync::Arc::new(move || {
            if let Some(db) = weak.upgrade() {
                db.request_journal_flush();
            }
        }));
        self.request_journal_flush();
    }
}
