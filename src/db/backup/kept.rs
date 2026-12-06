//! \[EXTENSION\] A checkpoint kept by a store (RULES.md D1537, D1542).
//! Once a checkpoint's image is recorded, a database on a store tells the
//! store, which writes it as an immutable object naming the files as they
//! stood, and keeps it as STORAGE.RETAIN_SECONDS says. The log is then kept
//! from the first record the oldest checkpoint kept for that long needs,
//! so a copy may branch from any point since.
//!
//! The file system of a database on a store is made here too, over the
//! target STORAGE.STORE names, its cache reserved of the memory budget.

use std::sync::Arc;

use crate::db::files::DatabaseFiles;
use crate::db::image::Image;
use crate::db::{Database, State};
use crate::disk::io::FileSystem;
use crate::disk::store::{Checkpointed, JournalOptions, StoreFileSystem, StoreOptions};
use crate::error::Result;
use crate::log::Lsn;
use crate::settings::{STORAGE_CACHE_BYTES, STORAGE_JOURNAL, STORAGE_JOURNAL_BYTES, STORAGE_RETAIN_SECONDS, STORAGE_STORE};

/// Microseconds in a second.
const MICROS: i64 = 1_000_000;

impl State {
    /// Records `image` (`record_image`) and has the store keep it, if the
    /// database is on one. The first record of the log the checkpoints kept
    /// still need.
    ///
    /// # Errors
    ///
    /// As `record_image`; SQLCODE -915 if the store cannot be written.
    pub(in crate::db) fn record_kept(&self, files: &DatabaseFiles, image: Image) -> Result<Lsn> {
        let image = self.record_image(files, image)?;
        let (fs, dir) = (&files.dir.0, &files.dir.1);
        let Some(versions) = fs.versions() else { return Ok(image.start) };
        let seconds = i64::try_from(self.settings.integer(STORAGE_RETAIN_SECONDS)).unwrap_or(i64::MAX);
        let checkpointed = Checkpointed {
            through: image.through.0,
            start: image.start.0,
            wall: image.wall,
            streams: image.streams.clone(),
            highest_id: image.highest_id,
            highest_timestamp: image.highest_timestamp,
            image: image.encode()?,
            retain: seconds.saturating_mul(MICROS),
            now: self.clock.now(),
        };
        Ok(versions.checkpointed(dir, &checkpointed)?.map_or(image.start, |kept| image.start.min(Lsn(kept))))
    }
}

impl Database {
    /// The file system of this database's files: `local`, or a store's
    /// over it if STORAGE.STORE names one (RULES.md D1530, D1535), its
    /// spaces' journals in the directory of `local` STORAGE.JOURNAL names,
    /// if it names one (RULES.md D3592).
    ///
    /// # Errors
    ///
    /// As `open_target`; SQLCODE -918 if the budget has no room for the
    /// cache.
    pub(in crate::db) fn stored(&self, local: Arc<dyn FileSystem>) -> Result<Arc<dyn FileSystem>> {
        let st = self.snapshot()?;
        let location = st.settings.word(STORAGE_STORE).to_owned();
        if location.is_empty() {
            return Ok(local);
        }
        let store = self.open_target(&location)?;
        let cache_bytes = usize::try_from(st.settings.integer(STORAGE_CACHE_BYTES)).unwrap_or(usize::MAX);
        let dir = Some(st.settings.word(STORAGE_JOURNAL)).filter(|d| !d.is_empty()).map(std::path::PathBuf::from);
        let discard = self.background().backups.journal_given_up();
        let journal = (dir.is_some() || discard.is_some()).then(|| JournalOptions {
            dir,
            fs: Arc::clone(&local),
            discard,
            bytes: u64::try_from(st.settings.integer(STORAGE_JOURNAL_BYTES)).unwrap_or(u64::MAX),
        });
        let options = StoreOptions { cache_bytes, local, budget: Some(Arc::clone(&st.memory)) };
        Ok(Arc::new(StoreFileSystem::journaled(store, options, journal)?))
    }
}
