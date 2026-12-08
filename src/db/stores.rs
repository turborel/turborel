//! \[EXTENSION\] Where a database kept in a directory keeps its log and
//! its catalog (RULES.md D25, D39). They are plug-ins, as its engines,
//! index methods and spill areas are. Each is given the place the database
//! is kept (`StorePlace`), which one keeping its part elsewhere, replicated
//! or remote, need not use.
//!
//! A `LogStorage` makes a database's log, a `Log` (`log.rs`), or opens the
//! one it made. The built-in is a segmented file log in the directory's
//! `log/` (`FileLogs`). A log opened holds every record synced before. One
//! a kept database may be recovered from is durable
//! (`LogCapabilities::durable`).
//!
//! A `CatalogStorage` makes a database's `CatalogStore`, or opens the one
//! it made. The store keeps records, each an image of the database as of a
//! checkpoint (`db/image.rs`), opaque to it. It gives back the last whole
//! one, which says what state the database's files are in. The built-in
//! keeps them in two files of the directory, by turns
//! (`db/catalog_file.rs`). Another may keep them elsewhere, replicated or
//! remote, using none of the place it is given.
//!
//! A catalog store keeps this contract (RULES.md R-SAFE-3), which
//! `test/integration/contracts.rs` checks for the built-in.
//! * `record` returns once the record is durable. `last` gives it from then
//!   on, and after the store is opened again, until another is recorded.
//! * A record a crash cut short is never given, and the one before stands.
//! * A store may forget every record but the last.
//! * `open` gives none for a place where no store was made, and `create`
//!   refuses a place where one was.
//! * Methods may be called from several threads at once (`Send + Sync`).
//! * No method may call back into the `Database` (RULES.md R-ERR-4).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use std::sync::RwLock;

use super::Database;
use super::catalog_file::CatalogFiles;
use super::formats::FileFormats;
use super::standby::Grouping;
use crate::diagnostics::{Diagnostics, Event, Extension};
use crate::disk::block::{BlockOptions, Owner};
use crate::disk::encoding::Pipeline;
use crate::disk::io::FileSystem;
use crate::error::Result;
use crate::error::{Code, SqlError};
use crate::hash::HashFunction;
use crate::log::{FileLog, FileLogOptions, Log, Lsn};
use crate::sync::{read, write};

mod member;
pub use member::{DirectoryKind, MEMBER, STANDALONE, member_file_text, record_member_file, recorded_kind};
pub(super) use member::{MEMBER_STAGED, record_if};

/// \[EXTENSION\] Where a database kept in a directory is, for a plug-in
/// keeping a part of it. It gives the file system and directory, and the
/// formats of its files (`db/formats.rs`).
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct StorePlace<'a> {
    /// The database's file system.
    pub fs: &'a Arc<dyn FileSystem>,
    /// Its directory.
    pub dir: &'a Path,
    /// What its files are checksummed with and encoded through.
    pub formats: &'a FileFormats,
    /// The position its log is known durable through, as its last image
    /// records it. A log need not check what it holds before it.
    pub through: Lsn,
    /// Where the database's events go, for a failure its store goes on
    /// past, if it is told one (RULES.md D40, D56).
    pub events: Option<&'a Arc<dyn Diagnostics>>,
    /// \[DESIGN\] Whose log it keeps, its database's id and stream, if it
    /// is known. A log of files names it in each segment, and refuses a
    /// segment that names another (RULES.md D1641).
    pub owner: Option<Owner>,
    /// \[DESIGN\] The database's files beneath the view of its service, `fs`
    /// unless that view is one. A log that outlasts the service it is
    /// opened in, as a group's journal does, is kept through them, so the
    /// service's end fences none of its segments (RULES.md D4313).
    pub lasting: &'a Arc<dyn FileSystem>,
}

impl<'a> StorePlace<'a> {
    /// The place in `dir` of `fs`, its files of `formats`, nothing of its
    /// log known.
    pub fn new(fs: &'a Arc<dyn FileSystem>, dir: &'a Path, formats: &'a FileFormats) -> StorePlace<'a> {
        StorePlace { fs, dir, formats, through: Lsn(0), events: None, owner: None, lasting: fs }
    }

    /// The same place, its log `owner`'s.
    #[must_use]
    pub fn owned_by(self, owner: Owner) -> StorePlace<'a> {
        StorePlace { owner: Some(owner), ..self }
    }

    /// The same place, its stores telling `events` of the failures they go
    /// on past.
    #[must_use]
    pub fn telling(self, events: &'a Arc<dyn Diagnostics>) -> StorePlace<'a> {
        StorePlace { events: Some(events), ..self }
    }

    /// The same place, its database's files beneath its service's view
    /// `lasting` (RULES.md D4313).
    #[must_use]
    pub fn outlasting(self, lasting: &'a Arc<dyn FileSystem>) -> StorePlace<'a> {
        StorePlace { lasting, ..self }
    }

    /// The same place, its log known durable through `through`.
    #[must_use]
    pub fn through(self, through: Lsn) -> StorePlace<'a> {
        StorePlace { through, ..self }
    }
}

/// \[EXTENSION\] A log a `LogStorage` opened, and what opening it did.
pub struct OpenedLog {
    /// The log.
    pub log: Arc<dyn Log>,
    /// Bytes cut from its end, which writes a crash interrupted left, of
    /// records never synced. The database reports them
    /// (`RecoveryReport::cut`).
    pub cut: u64,
}

/// \[EXTENSION\] A kind of log, given to a database before it is opened
/// from its files (`Database::set_log_storage`).
pub trait LogStorage: Send + Sync {
    /// Its name, for messages and events.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// The log at `place`, if one was made there, holding every record
    /// synced before, and what opening it cut.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be read; -916 if what is there is not a
    /// log of this kind, or is damaged so a record synced may be lost, and
    /// then nothing is cut.
    fn open(&self, place: &StorePlace<'_>) -> Result<Option<OpenedLog>>;
    /// Whether a log was made at `place`, with nothing there changed. No
    /// tail is cut nor segment removed, as opening it may.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if that cannot be found out.
    fn exists(&self, place: &StorePlace<'_>) -> Result<bool>;
    /// A new log at `place`, holding no record.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one is there already; -915 if it cannot be made.
    fn create(&self, place: &StorePlace<'_>) -> Result<Arc<dyn Log>>;
}

/// \[EXTENSION\] The built-in kind of log, a segmented file log in the
/// directory's `log/`, of `options` (`log/file.rs`), its segments of the
/// place's formats.
#[derive(Clone, Default)]
pub struct FileLogs {
    /// Its segments' size, and its durability as it is made or opened,
    /// changed after by `Log::set_durability` (LOG.DURABILITY).
    pub options: FileLogOptions,
}

/// The directory of a `FileLogs` log at `place`.
fn log_dir(place: &StorePlace<'_>) -> PathBuf {
    place.dir.join(LOG_DIR)
}

/// \[DESIGN\] The directory of a database's directory the built-in file
/// logs keep their segments in.
pub const LOG_DIR: &str = "log";

/// \[EXTENSION\] The file of a database's directory that records what the
/// directory holds, a database kept alone or a member, and of a directory
/// made a group in place the member its node took (RULES.md D2932, D3670,
/// `stores/member.rs`). It is the node's own, so an export, which a new
/// member installs and a backup keeps, leaves it behind.
pub const MEMBER_FILE: &str = "member";

impl LogStorage for FileLogs {
    fn name(&self) -> &'static str {
        "files"
    }

    fn exists(&self, place: &StorePlace<'_>) -> Result<bool> {
        FileLog::exists(&**place.fs, &log_dir(place))
    }

    fn open(&self, place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        let dir = log_dir(place);
        if !FileLog::exists(&**place.fs, &dir)? {
            return Ok(None);
        }
        let formats = (place.formats.hashes.as_slice(), place.formats.encodings.as_slice());
        let (log, recovery) = FileLog::open_through(Arc::clone(place.fs), &dir, formats, owned(&self.options, place), place.through)?;
        Ok(Some(OpenedLog { log: Arc::new(told(log, place)), cut: recovery.cut }))
    }

    fn create(&self, place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        let options = FileLogOptions { pipeline: place.formats.pipeline.clone(), ..owned(&self.options, place) };
        let log = FileLog::create(Arc::clone(place.fs), &log_dir(place), Arc::clone(&place.formats.hash), options)?;
        Ok(Arc::new(told(log, place)))
    }
}

/// `options`, its segments made and opened as `place`'s log's, if it
/// names whose that is (RULES.md D1641).
pub(crate) fn owned(options: &FileLogOptions, place: &StorePlace<'_>) -> FileLogOptions {
    let blocks = BlockOptions { owner: place.owner.or(options.blocks.owner), ..options.blocks };
    FileLogOptions { blocks, ..options.clone() }
}

/// `log`, telling the events of `place`, if it has any.
fn told(log: FileLog, place: &StorePlace<'_>) -> FileLog {
    match place.events {
        Some(events) => log.telling(Arc::clone(events)),
        None => log,
    }
}

/// \[EXTENSION\] A kind of catalog store, given to a database before it is
/// opened from its files (`Database::set_catalog_storage`).
pub trait CatalogStorage: Send + Sync {
    /// Its name, for messages and events.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// The store at `place`, if one was made there.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be read; -916 if what is there is not a
    /// store of this kind.
    fn open(&self, place: &StorePlace<'_>) -> Result<Option<Box<dyn CatalogStore>>>;
    /// A new store at `place`, holding no record.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if one is there already, or it cannot be made.
    fn create(&self, place: &StorePlace<'_>) -> Result<Box<dyn CatalogStore>>;
}

/// \[EXTENSION\] A database's catalog store, as the module's documentation
/// tells.
pub trait CatalogStore: Send + Sync {
    /// Records `record`, durably. `compact_after`, the setting
    /// CATALOG.COMPACT_AFTER_IMAGES, is how many records the database would
    /// have it hold before it keeps only the last. A store that keeps only
    /// the last anyway may ignore it.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be made durable. The record then stands
    /// or not, as a crash would have left it.
    fn record(&self, record: &[u8], compact_after: usize) -> Result<()>;
    /// The last record, if one was recorded.
    fn last(&self) -> Option<Vec<u8>>;
    /// \[DESIGN\] Records from now on checksummed with `hash` and encoded
    /// through `pipeline`, as STORAGE.CHECKSUM_KEY and STORAGE.ENCODINGS
    /// say (RULES.md D48). The built-in store writes its next record to a
    /// new file so. What it recorded before is read as it was. By default
    /// nothing changes, as of a store that keeps no file.
    fn set_formats(&self, _hash: Arc<dyn HashFunction>, _pipeline: Pipeline) {}
    /// \[DESIGN\] How many of its files are in other formats than
    /// `set_formats` last gave (RULES.md D48). The built-in store has one
    /// or none. By default there are none, as of a store that keeps no file.
    fn formats_behind(&self) -> u64 {
        0
    }
}

/// Where a database keeps its catalog and its log, once it is kept in a
/// directory.
pub(super) struct Storages {
    catalog: RwLock<Arc<dyn CatalogStorage>>,
    /// None for the built-in, of `OpenOptions::log`.
    log: RwLock<Option<Arc<dyn LogStorage>>>,
    /// \[EXTENSION\] What makes it, kept by no group, a group of one in
    /// place, if set (`standby/grouped.rs`, RULES.md D2930).
    grouping: RwLock<Option<Arc<dyn Grouping>>>,
    /// \[EXTENSION\] The kind of directory its first opening expects,
    /// until that opening takes it (RULES.md D3670).
    awaited: member::Awaited,
}

impl Default for Storages {
    fn default() -> Storages {
        Storages {
            catalog: RwLock::new(Arc::new(CatalogFiles)),
            log: RwLock::new(None),
            grouping: RwLock::new(None),
            awaited: member::Awaited::default(),
        }
    }
}

impl Storages {
    /// Where what makes its database a group of one in place is kept.
    pub(super) fn grouping(&self) -> &RwLock<Option<Arc<dyn Grouping>>> {
        &self.grouping
    }

    /// The kind of directory its first opening expects (RULES.md D3670).
    fn awaited(&self) -> &member::Awaited {
        &self.awaited
    }
}

impl Database {
    /// \[EXTENSION\] Keeps its catalog with `storage`, once it is opened from
    /// its files (`Database::open_files`), instead of in the built-in
    /// catalog files (RULES.md D25, D39). A database opened again must be
    /// given the storage that made its catalog.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is already opened from its files, or a setting
    /// it declares is refused (`Configurable`, RULES.md D36).
    pub fn set_catalog_storage(&self, storage: Box<dyn CatalogStorage>) -> Result<()> {
        if self.files()?.is_some() {
            return Err(SqlError::new(Code::Api, "[DESIGN] a catalog's storage is chosen before its database is opened from its files"));
        }
        let storage: Arc<dyn CatalogStorage> = Arc::from(storage);
        self.declare_plugin(storage.name(), storage.configurable())?;
        *write(&self.storages().catalog)? = Arc::clone(&storage);
        self.emit(&Event::Registered { kind: Extension::CatalogStorage, name: storage.name().to_owned() });
        self.tell_plugin(storage.configurable())
    }

    /// \[EXTENSION\] Keeps its log with `storage`, once it is opened from
    /// its files (`Database::open_files`), instead of in the built-in file
    /// log of `OpenOptions::log` (RULES.md D25, D39). A database opened again
    /// must be given the storage that made its log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is already opened from its files, or a setting
    /// it declares is refused (`Configurable`, RULES.md D36).
    pub fn set_log_storage(&self, storage: Box<dyn LogStorage>) -> Result<()> {
        if self.files()?.is_some() {
            return Err(SqlError::new(Code::Api, "[DESIGN] a log's storage is chosen before its database is opened from its files"));
        }
        let storage: Arc<dyn LogStorage> = Arc::from(storage);
        self.declare_plugin(storage.name(), storage.configurable())?;
        *write(&self.storages().log)? = Some(Arc::clone(&storage));
        self.emit(&Event::Registered { kind: Extension::LogStorage, name: storage.name().to_owned() });
        self.tell_plugin(storage.configurable())
    }

    /// The kind of log it is kept with, the one set, else the built-in of
    /// `options`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned (RULES.md R-ERR-4).
    pub(super) fn log_storage(&self, options: &FileLogOptions) -> Result<Arc<dyn LogStorage>> {
        Ok(self.log_storage_set()?.unwrap_or_else(|| Arc::new(FileLogs { options: options.clone() })))
    }

    /// The kind of log set to keep it with, if one was.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned (RULES.md R-ERR-4).
    pub(super) fn log_storage_set(&self) -> Result<Option<Arc<dyn LogStorage>>> {
        Ok(read(&self.storages().log)?.clone())
    }

    /// The kind of store its catalog is kept in.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned (RULES.md R-ERR-4).
    pub(super) fn catalog_storage(&self) -> Result<Arc<dyn CatalogStorage>> {
        Ok(Arc::clone(&*read(&self.storages().catalog)?))
    }
}
