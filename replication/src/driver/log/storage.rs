//! \[EXTENSION\] `GroupLogs` as the core's log storage (RULES.md D57).
//! It opens a replica's log from its driver given, from a journal plug-in,
//! or from the file log in the directory's `log/`, making the driver as
//! the database opens, and creates it so for a new group.

use std::sync::{Arc, PoisonError};

use turborel::db::{LogStorage, OpenedLog, StorePlace};
use turborel::error::{Code, Result, SqlError};
use turborel::log::{FileLog, FileLogOptions, Log};

use super::super::misuse;
use super::{GROUP_LOGS, GroupLogs};
use crate::storage::{journal_dir, told};
use crate::{LogJournal, Lsn, Recovered};

/// \[EXTENSION\] The journal kept in `log`, the file log of a member's
/// `log/`, and what it holds (RULES.md D3511). A file log checks each block
/// by its checksum as it reads it, so an entry no journal's entry is was
/// written there by something other than a journal. That is the log of a
/// database kept by no group, and a node started as a member over such a
/// directory is refused, saying how such a database becomes a member. A
/// directory's member file says what it holds, and the database refuses a
/// member's start over one kept alone before this is reached (RULES.md
/// D3670). This check stays for a directory made before the member file
/// recorded that, which holds none.
///
/// # Errors
///
/// SQLCODE -910 if an entry is of no journal, and the log's errors reading.
pub(in crate::driver) fn opened_journal(log: Arc<dyn Log>) -> Result<(LogJournal, Recovered)> {
    LogJournal::open(log).map_err(|e| {
        if e.code != Code::Corrupt {
            return e;
        }
        SqlError::new(
            Code::Api,
            format!(
                "[EXTENSION] RULES.md D3511: the log in the directory's log/ is no replica's journal, as the log of a database kept by no group is ({}), so the directory is not started as a member. A database kept alone becomes a member by ALTER DATABASE REPLICATION MEMBERS, and a new member starts over an empty directory",
                e.msg
            ),
        )
    })
}

/// Whether a journal recovered holds anything, a state, a record, or
/// records let go.
fn holds_any(recovered: &Recovered) -> bool {
    recovered.state.is_some() || !recovered.records.is_empty() || recovered.first > Lsn(0)
}

impl LogStorage for GroupLogs {
    fn name(&self) -> &'static str {
        GROUP_LOGS
    }

    fn open(&self, place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        if let Some(driver) = self.driver() {
            return Ok(Some(OpenedLog { log: driver.log(), cut: 0 }));
        }
        let Some(files) = &self.files else { return Ok(None) };
        if let Some(open) = &self.journal {
            let opened = self.plugin_journal(open)?;
            if !holds_any(&opened.1) {
                *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = Some(opened);
                return Ok(None);
            }
            return Ok(Some(OpenedLog { log: self.made_of(opened, false)?.log(), cut: 0 }));
        }
        // `place.through` counts in the group's positions, not the
        // journal's, so every segment is checked. [DESIGN] RULES.md D4313.
        // The journal is the driver's, kept across the database's services,
        // so it is kept through the files beneath their views.
        let formats = (place.formats.hashes.as_slice(), place.formats.encodings.as_slice());
        let opened = FileLog::open_made(Arc::clone(place.lasting), &journal_dir(place), formats, files.options.clone(), Lsn(0))?;
        let Some((journal, recovery)) = opened else { return Ok(None) };
        let driver = self.made(told(journal, place), false)?;
        self.keep_remake(files, place, files.options.clone());
        Ok(Some(OpenedLog { log: driver.log(), cut: recovery.cut }))
    }

    /// On files, whether the directory holds the journal. Of a driver
    /// given, it holds none, as the journal is the driver's. \[EXTENSION\]
    /// Once the driver is made from the directory's journal, or a journal
    /// plug-in's, it holds one, so a database opened again in place that
    /// finds no catalog beside it is refused, never made anew over what
    /// its journal let go (RULES.md D3620).
    fn exists(&self, place: &StorePlace<'_>) -> Result<bool> {
        if self.files.is_none() {
            return Ok(false);
        }
        if self.driver().is_some() {
            return Ok(true);
        }
        if let Some(open) = &self.journal {
            let opened = self.plugin_journal(open)?;
            let held = holds_any(&opened.1);
            *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = Some(opened);
            return Ok(held);
        }
        FileLog::exists(&**place.fs, &journal_dir(place))
    }

    fn create(&self, place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        if let Some(driver) = self.driver() {
            return Ok(driver.log());
        }
        let files = self.files.as_ref().ok_or_else(|| misuse("the log storage has no driver"))?;
        if let Some(open) = &self.journal {
            return Ok(self.made_of(self.plugin_journal(open)?, true)?.log());
        }
        let options = FileLogOptions { pipeline: place.formats.pipeline.clone(), ..files.options.clone() };
        let journal = FileLog::create(Arc::clone(place.lasting), &journal_dir(place), Arc::clone(&place.formats.hash), options.clone())?;
        let log = self.made(told(journal, place), true)?.log();
        self.keep_remake(files, place, options);
        Ok(log)
    }
}
