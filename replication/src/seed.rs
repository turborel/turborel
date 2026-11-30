//! \[EXTENSION\] A new member's journal seeded from a backup and the
//! archive (RULES.md D1492). The core assembles the backup's files
//! (`Database::seed_member`), and the records it hands over are written
//! here as the journal's, in the directory's `log/` as the group's log
//! storage keeps it (`GroupLogs::in_files`). Each is given the database,
//! and no state is written. So the replica, opened, is made from its
//! journal recovering (`Vr::restart`), and its database holds the log
//! through the last record. It recovers from the group then, which checks
//! the records against the primary's log and sends the rest (`vr/recovery.rs`).

use std::sync::Arc;

use turborel::db::backup::{SeedJournal, SeedOptions, SeedReport};
use turborel::db::{Database, StorePlace};
use turborel::error::Result;
use turborel::log::{FileLog, FileLogOptions, Log};

use crate::storage::journal_dir;
use crate::{Journal, LogJournal, Lsn};

/// \[EXTENSION\] The journal a seed's records are written to, a file log of
/// `options` in the directory's `log/`.
#[derive(Clone, Default)]
pub struct JournalSeed {
    /// The options of the journal's file log, as the group's log storage
    /// opens it.
    pub options: FileLogOptions,
}

impl SeedJournal for JournalSeed {
    fn write(&self, place: &StorePlace<'_>, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<()> {
        let options = FileLogOptions { pipeline: place.formats.pipeline.clone(), ..self.options.clone() };
        let file = FileLog::create(Arc::clone(place.fs), &journal_dir(place), Arc::clone(&place.formats.hash), options)?;
        let log: Arc<dyn Log> = Arc::new(file);
        let (mut journal, _) = LogJournal::open(log)?;
        let mut last = None;
        for record in records {
            let (at, bytes) = record?;
            journal.persist(at, &bytes)?;
            last = Some(at);
        }
        if let Some(last) = last {
            journal.delivered(last)?;
        }
        journal.flush()?;
        Ok(())
    }
}

/// \[EXTENSION\] Seeds `db`'s member in `options.dir` from the newest backup
/// at `options.location` and the archive (RULES.md D1492), its journal a
/// file log of `log` in `log/`.
///
/// # Errors
///
/// As `Database::seed_member` fails.
pub fn seed_member(db: &Database, options: &SeedOptions, log: FileLogOptions) -> Result<SeedReport> {
    db.seed_member(options, &JournalSeed { options: log })
}
