//! \[EXTENSION\] A database's backups, archive, restore points and restores
//! (RULES.md D160 to D166). These are the parts that need the database,
//! over the formats and targets of `backup.rs`.
//!
//! * `take.rs` takes an online backup, full or incremental (D160).
//! * `restore.rs` and `chain.rs` restore from a backup and the archive, to
//!   a recovery target (D162, D164, D165). `assemble.rs` makes a restored
//!   file of a backup's chain. `seed.rs` seeds a replica group's new member
//!   from them (D1492).
//! * `verify.rs` checks a backup's objects without restoring it (D161).
//! * `archive.rs` is the job archiving the log, and the floor below which a
//!   checkpoint keeps the log until it is archived (D163).
//! * `history.rs` is the durable history INFORMATION_SCHEMA shows (D166).
//! * `points.rs` holds restore points, and a target rescanned.
//! * `statements.rs` holds the SQL statements, and `allowed.rs` the node's
//!   bound on the targets they name (D3050).

mod allowed;
mod archive;
mod assemble;
pub mod chain;
mod choose;
mod copies;
mod history;
mod in_place;
mod journaled;
mod kept;
mod points;
mod restore;
mod round;
mod seed;
mod statements;
mod take;
mod verify;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub(super) use self::archive::archived;
pub use self::choose::Chosen;
pub use self::copies::{CopyEntry, CopyOptions, CopyReport};
pub use self::history::HeldBytes;
pub(crate) use self::history::{held_bytes, history_entries};
pub use self::in_place::RangeRestorer;
pub(in crate::db) use self::journaled::end_journal;
pub use self::points::Rescanned;
pub use self::restore::{KeptRecords, RestoreOptions, RestoreReport, STAGING};
pub use self::seed::{SeedJournal, SeedOptions, SeedReport};
pub(in crate::db) use self::statements::unix_micros_of;
pub use self::take::{BackupOptions, BackupReport};
pub use self::verify::Verified;
use super::formats::FileFormats;
use super::{Database, State};
use crate::backup::history::BackupEntry;
use crate::backup::object::{Reading, Writing};
use crate::backup::{BackupTarget, TargetProvider, Targets, scheme_of};
use crate::error::Result;
use crate::log::Lsn;
use crate::plugin::bridge::archive::archive_targets;
use crate::plugin::bridge::backup::PluginTargets;
use crate::plugin::manifest::HostKind;
use crate::sync::lock_builtin;

/// \[EXTENSION\] A backup under way. It holds its entry, and its bytes
/// copied of those it has to copy.
#[derive(Debug, Clone)]
pub struct Progress {
    /// What the history will record of it.
    pub entry: BackupEntry,
    /// The bytes of its files read so far.
    pub done: u64,
    /// The bytes of its files.
    pub total: u64,
}

/// \[EXTENSION\] What a database keeps of its backups while it runs. That
/// is the providers of targets, the backups under way, its history once
/// read, and the archiver's place and turn.
#[derive(Default)]
pub(crate) struct Backups {
    targets: Targets,
    pub(crate) running: Mutex<BTreeMap<String, Progress>>,
    history: Mutex<Option<history::HistoryFile>>,
    archiver: Mutex<archive::Archiver>,
    /// The archiver's turn, so two rounds never write one record twice.
    rounds: round::Rounds,
    /// Ids given, so two backups begun in one microsecond differ.
    taken: AtomicU64,
    /// The names of restore points being made, so two made at once never
    /// take one name (RULES.md D1595).
    naming: Mutex<BTreeSet<String>>,
    /// The files the database was opened from, while it is open, whose
    /// copies INFORMATION_SCHEMA.DATABASE_COPIES shows (RULES.md D1543).
    files: Mutex<std::sync::Weak<super::files::DatabaseFiles>>,
    /// The id of the store journal the next open gives up, if one was named
    /// (RULES.md D3594).
    discard: Mutex<Option<String>>,
}

impl Backups {
    /// Keeps `files` as those whose copies are shown.
    pub(in crate::db) fn attached(&self, files: &Arc<super::files::DatabaseFiles>) {
        *lock_builtin(&self.files) = Arc::downgrade(files);
    }

    /// The copy relations of the database open, none if it is closed or
    /// not on a store.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read.
    pub(crate) fn copy_entries(&self) -> Result<Vec<CopyEntry>> {
        let files = lock_builtin(&self.files).upgrade();
        files.map_or(Ok(Vec::new()), |files| copies::entries(&files))
    }

    /// The bytes the store the database open is kept on holds of its
    /// history, as last counted (RULES.md D2532, D2533). There are none
    /// apart if it is closed or not on a store.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the store has no space of the database open.
    pub(crate) fn store_history(&self) -> Result<crate::disk::store::HistoryCount> {
        let Some(files) = lock_builtin(&self.files).upgrade() else { return Ok(crate::disk::store::HistoryCount::NoStore) };
        let (fs, dir) = (&files.dir.0, &files.dir.1);
        fs.versions().map_or(Ok(crate::disk::store::HistoryCount::NoStore), |versions| versions.history(dir))
    }

    /// Whether the database open is kept on a store, whose history its job
    /// `turborel-history` counts as it opens (RULES.md D2533).
    pub(crate) fn on_store(&self) -> bool {
        lock_builtin(&self.files).upgrade().is_some_and(|files| files.dir.0.versions().is_some())
    }

    /// Walks the store the database open is kept on and counts the bytes
    /// of its history, unless they are counted (RULES.md D2533).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read; -916 if a manifest or leaf
    /// read is damaged.
    pub(crate) fn count_store_history(&self) -> Result<()> {
        let Some(files) = lock_builtin(&self.files).upgrade() else { return Ok(()) };
        let (fs, dir) = (&files.dir.0, &files.dir.1);
        fs.versions().map_or(Ok(()), |versions| versions.count_history(dir))
    }

    /// \[EXTENSION\] What the store the database open is kept on counted
    /// of its work, none if it is closed or not on a store (RULES.md D3542).
    pub(crate) fn store_counts(&self) -> Option<crate::disk::store::StoreCounts> {
        let files = lock_builtin(&self.files).upgrade()?;
        files.dir.0.versions().map(crate::disk::store::Versions::counts)
    }

    /// \[DESIGN\] Whether the database open still holds the claim of its
    /// store's space, by a look at the newest manifest (RULES.md D3540). A
    /// database closed or not on a store loses none.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read; -916 if the manifest read
    /// is damaged.
    pub(crate) fn confirm_claim(&self) -> Result<bool> {
        let Some(files) = lock_builtin(&self.files).upgrade() else { return Ok(true) };
        let (fs, dir) = (&files.dir.0, &files.dir.1);
        fs.versions().map_or(Ok(true), |versions| versions.confirm_claim(dir))
    }
}

impl Database {
    /// \[DESIGN\] The fence job's look (RULES.md D3540). It looks at the
    /// store whether the database still holds its claim, and once it does
    /// not, the file manager notes the claim lost, so every statement is
    /// refused and `fenced` told, and the job asks to look no more. While
    /// it holds the claim, the job asks to look again STORAGE.FENCE_CHECK_MS
    /// later, as the setting is then.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; else as `confirm_claim`.
    pub(in crate::db) fn check_fence(&self) -> Result<Option<std::time::Duration>> {
        let st = self.snapshot()?;
        // The store's look fences its space, and the lock's test then says
        // so to the file manager, which notes the claim lost.
        let claimed = self.background().backups.confirm_claim()?;
        let held = st.files.confirm_held();
        if !claimed || !held {
            return Ok(None);
        }
        let period = u64::try_from(st.settings.integer(crate::settings::STORAGE_FENCE_CHECK_MS)).unwrap_or(1);
        Ok(Some(std::time::Duration::from_millis(period)))
    }
}

/// \[EXTENSION\] The first position of the log a checkpoint keeps, as the
/// archive needs (RULES.md D163). It is every position until the archiver
/// knows how far the archive goes, then the last archived. It is none
/// while archiving is off.
#[derive(Debug)]
pub(crate) struct Floor(AtomicU64);

/// A floor holding nothing back.
const FREE: u64 = u64::MAX;

impl Default for Floor {
    fn default() -> Self {
        Floor(AtomicU64::new(FREE))
    }
}

impl Floor {
    /// Holds nothing back, as archiving is off.
    pub(crate) fn free(&self) {
        self.0.store(FREE, Ordering::Release);
    }

    /// Holds every record back, if nothing is held yet, as archiving is
    /// on and how far it went is not yet known.
    pub(crate) fn hold_all(&self) {
        // Only from FREE, so a floor already set by the archiver stays.
        let _ = self.0.compare_exchange(FREE, 0, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Whether it holds anything back, as it does while archiving is on.
    pub(crate) fn holds(&self) -> bool {
        self.0.load(Ordering::Acquire) != FREE
    }

    /// Holds back the records from `first` on, the last archived.
    pub(crate) fn hold_from(&self, first: Lsn) {
        self.0.store(first.0, Ordering::Release);
    }

    /// Where a checkpoint that would truncate the log before `needed`
    /// truncates it.
    pub(crate) fn clamp(&self, needed: Lsn) -> Lsn {
        Lsn(needed.0.min(self.0.load(Ordering::Acquire)))
    }
}

impl Database {
    /// \[EXTENSION\] Registers `provider`, so locations of its scheme name
    /// its targets in BACKUP DATABASE, ARCHIVE.TARGET and restores (RULES.md
    /// D166). It replaces any provider of that scheme, the built-in ones
    /// among them.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn register_target_provider(&self, provider: Arc<dyn TargetProvider>) -> Result<()> {
        self.snapshot()?;
        self.backups().targets.register(provider);
        Ok(())
    }

    /// \[EXTENSION\] The target at `location`, of the provider its scheme
    /// names (RULES.md D166). It is one registered, else a host plug-in's
    /// archive of that scheme (D274), else an extension's (D169), else
    /// none.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no provider has its scheme, or as the provider fails.
    pub fn open_target(&self, location: &str) -> Result<Arc<dyn BackupTarget>> {
        let targets = &self.backups().targets;
        let Some(scheme) = scheme_of(location).filter(|scheme| !targets.serves(scheme)) else { return targets.open(location) };
        if let Some(archive) = self.host_archive(scheme)? {
            return archive.open(location);
        }
        match self.extension_target(scheme)? {
            Some(extension) => extension.open(location),
            None => targets.open(location),
        }
    }

    /// \[EXTENSION\] The archive of `scheme` a host plug-in declares, if
    /// one does (RULES.md D274).
    fn host_archive(&self, scheme: &str) -> Result<Option<PluginTargets>> {
        let found = self.host_objects(HostKind::Archive)?.into_iter().find(|(d, _)| d.name.eq_ignore_ascii_case(scheme));
        Ok(found.map(|(_, link)| archive_targets(&link)))
    }

    /// \[EXTENSION\] The backups under way.
    pub fn backups_running(&self) -> Vec<Progress> {
        lock_builtin(&self.backups().running).values().cloned().collect()
    }

    /// What it keeps of its backups.
    pub(super) fn backups(&self) -> &Backups {
        &self.background().backups
    }

    /// The formats its files are written and read in now. Its backup
    /// objects are written and read in them too (RULES.md D161).
    fn object_formats(&self) -> Result<(Writing, Reading)> {
        formats_of(&*self.snapshot()?)
    }
}

/// The formats the files of `st` are written and read in now.
fn formats_of(st: &State) -> Result<(Writing, Reading)> {
    let FileFormats { hash, pipeline, hashes, encodings } = st.layout(&st.settings)?.formats;
    Ok((Writing { hash, pipeline }, Reading { hashes, encodings }))
}
