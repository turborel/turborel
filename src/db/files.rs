//! \[DESIGN\] A database kept in a directory (RULES.md D25). It is opened
//! with `Database::open`, checkpointed as it runs (`db/checkpoint.rs`),
//! and closed with `Database::close`.
//!
//! ```text
//! catalog.0, .1      the catalog file (`db/catalog_file.rs`)
//! data               the pager file of the row and column stores' tables
//!                    and of every index method's pages, shadowed
//!                    (`disk/shadow.rs`)
//! data.shadow0, 1    what was written to it since the last checkpoint
//! log/               the log (`log/file.rs`)
//! tmp/               the files of spill areas (`spill.rs`), all it holds
//!                    removed when the database opens
//! transfer/          a state transfer a replica stages, removed when the
//!                    database first opens (`files/room/staged.rs`)
//! lock               locked while a process has the database open
//!                    (`FileSystem::lock`)
//! member             what the directory holds, written first
//!                    (`stores/member.rs`)
//! undo/              the row store's older row versions
//!                    (`engine/rows/undo.rs`), removed when the database
//!                    opens
//! plugins/           plug-ins' own files (`files/plugins.rs`), a
//!                    directory each, as written or shadowed as declared
//! groups/            the segments loads write groups to
//!                    (`engine/rows/frozen/extents.rs`)
//! ```
//!
//! Older row versions go to a log of their own on disk, so a long reader
//! under many updates holds disk, not memory, for them. It is never synced
//! and is begun anew whenever the database opens. No transaction outlives
//! the process, so no reader needs it after. The data file is shadowed, so
//! after a crash its tables and indexes are as the last checkpoint left
//! them, together.
//!
//! A directory holding no catalog gets new files. One that holds a
//! database's log but no catalog is refused (SQLCODE -910). If the catalog
//! file's last image is of a clean close at the log's end, the database is
//! reopened. The definitions are made again from its snapshot, and each
//! table and index reopened in place by its locator
//! (`StorageEngine::open_table`, `IndexMethod::open`). Otherwise it is
//! recovered (`db/recovery.rs`). The tables and indexes are reopened as the
//! checkpoint left them. The log is read from the image's start, or from
//! the oldest logged table's durable position if earlier. Definitions made
//! since are replayed, and changes undone and redone. Then the indexes are
//! mended for every row recovery touched (`State::mend_indexes`), and those
//! defined since the checkpoint built.
//!
//! Either way, a table its engine cannot reopen is made anew and its rows
//! replayed from the log. An index its method cannot reopen is built from
//! its table. One recovered records its image again, not clean, before
//! anything else runs. One reopened marks itself running (`running.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::backup::Floor;
use super::checkpoint::Checkpointer;
use super::formats::{FileFormats, FileLayout};
use super::image::Image;
use super::recovery::Definitions;
use super::snapshot::Snapshot;
use super::standby::Opening as FirstOpening;
use super::stores::{CatalogStore, OpenedLog, StorePlace, record_if};
use super::{Database, RecoveryReport, State, api};
use crate::catalog::QualifiedName;
use crate::diagnostics::{Diagnostics, Event};
use crate::disk::block::{BlockOptions, DATABASE_ID_BYTES, Owner};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{Durability, FileLock, FileSystem};
use crate::disk::pager::Pager;
use crate::disk::shadow::ShadowFileSystem;
use crate::engine::rows::{RowStore, TableFiles, TableOptions, UndoStore};
use crate::error::Result;
use crate::files::{FileManager, ServedFiles};
use crate::index::{
    AdjacencyMethod, BTreeMethod, FullTextMethod, HashMethod, JsonMethod, LabelsMethod, RTreeMethod, ReachabilityMethod, XmlMethod, xml,
};
use crate::log::{FileLogOptions, LOG_BUFFER, Log, Lsn, Records};
use crate::settings::Settings;
use crate::value::Value;

mod found;
mod reopened;
#[cfg(feature = "test-hooks")]
pub use reopened::opened_stamped;
mod remade;
mod reopening;
mod running;
pub(in crate::db) use remade::mark as mark_remade;
pub(in crate::db) use remade::unmark as unmark_remade;
use reopening::{segment_place, undo_log};

const DATA: &str = "data";
/// The directory of the spill areas' files (`spill.rs`).
const TEMP: &str = "tmp";
/// The directory of the log of older row versions.
const UNDO: &str = "undo";
/// The file locked while the database is open. An offline command that
/// leaves a request in a replicated database's directory, which it does
/// not open, takes it too, so no server holds the directory meanwhile
/// (RULES.md D2911).
pub const LOCK: &str = "lock";

/// \[DESIGN\] The row changes after which a checkpoint is taken by default.
/// It is as many as about 1 GiB of log holds, so `CHECKPOINT_BYTES` and
/// this come due together.
pub const CHECKPOINT_AFTER: u64 = 4_000_000;
/// \[DESIGN\] The bytes written to the tables file's side file after which
/// a checkpoint is taken by default, 1 GiB.
pub const CHECKPOINT_BYTES: u64 = 1 << 30;

/// \[DESIGN\] The bytes of a database's buffer pool by default, 128 MiB.
pub const POOL_BYTES: usize = 128 << 20;

/// \[DESIGN\] How a database kept in a directory is opened, as far as its
/// files do not fix it. They fix its settings fixed at creation
/// (`db/formats.rs`), its buffer pool by STORAGE.POOL_BYTES, and its log's
/// durability by LOG.DURABILITY.
#[derive(Clone)]
pub struct OpenOptions {
    /// The options of the log of older row versions (`undo/`). By default
    /// it has segments of `UNDO_SEGMENT_SIZE` and is never synced.
    pub undo: FileLogOptions,
    /// The bytes of older row versions gathered before they are written to
    /// it as one record (`engine/rows/undo.rs`); 0 writes each alone.
    pub undo_batch: usize,
}

/// \[DESIGN\] The default `OpenOptions::undo_batch`, 32 KiB, a few pages of
/// versions to a write. It is no setting, because `OpenOptions` keeps the
/// log of older row versions, which a database's files do not fix (D36).
pub const UNDO_BATCH: usize = 32 << 10;

/// \[DESIGN\] The default segment size of the log of older row versions,
/// 16 MiB, so its space comes back soon after the readers needing it end.
/// It is no setting, because `OpenOptions::undo` keeps it (RULES.md D36).
pub const UNDO_SEGMENT_SIZE: u64 = 16 << 20;

impl Default for OpenOptions {
    fn default() -> Self {
        // Never synced, so filling zeros ahead of it would gain nothing.
        let blocks = BlockOptions::default();
        let undo = FileLogOptions { segment_size: UNDO_SEGMENT_SIZE, durability: Durability::None, blocks, ..FileLogOptions::default() };
        OpenOptions { undo, undo_batch: UNDO_BATCH }
    }
}

/// \[DESIGN\] How a database is opened from its files. To serve, it is
/// recovered from its last checkpoint and its whole log. To follow a log a
/// group of replicas keeps (RULES.md D57), it is recovered from the
/// records before its last checkpoint only, as those after may not be
/// committed. It then follows from the first record it needs again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// To serve.
    Serve,
    /// To follow.
    Follow,
}

impl Mode {
    /// Where the image of a database made new holds the log through. It is
    /// the end to serve, and the start to follow, as none is known committed.
    fn end(self, log: &dyn Log) -> Lsn {
        match self {
            Mode::Serve => log.end(),
            Mode::Follow => Lsn(1),
        }
    }
}

/// \[DESIGN\] What opening a database's directory found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// No database was there, so one was created.
    Created,
    /// A database closed cleanly, reopened in place.
    Reopened,
    /// A database that stopped without closing, recovered from its last
    /// checkpoint and its log.
    Recovered(RecoveryReport),
}

/// What a database opened from a directory keeps to checkpoint and close.
pub(super) struct DatabaseFiles {
    pub(super) catalog: Arc<dyn CatalogStore>,
    /// The buffer pool of the data file, and the file in it.
    pub(super) data: Option<(Arc<BufferPool>, FileId)>,
    /// The shadowing file system the tables file is in.
    pub(super) shadows: Arc<ShadowFileSystem>,
    /// The checkpoints' turns and counters.
    pub(super) checkpointer: Checkpointer,
    /// The lock of its directory, until it is closed.
    pub(super) held: Mutex<Option<Arc<FileLock>>>,
    /// Its directory, and the file system of its file manager it is in.
    pub(super) dir: (Arc<dyn FileSystem>, PathBuf),
    /// The first record its checkpoints keep for the archive (RULES.md D163).
    pub(super) archived: Floor,
    /// Its id, given as it was made, which each image names (RULES.md D1641).
    pub(super) database: [u8; DATABASE_ID_BYTES],
    /// The image a checkpoint prepared its capture for and could not
    /// record, which the next checkpoint records first (RULES.md D4040).
    pub(super) unrecorded: Mutex<Option<Image>>,
}

/// \[DESIGN\] What is kept while a database is reopened. These are the
/// locators of its tables and indexes, the tables made anew, and the
/// indexes to build from their tables.
#[derive(Clone, Default)]
pub(super) struct Reopening {
    /// The locators of the tables and indexes, by name and generation. The
    /// image's snapshot makes each table of its generation, reopened. A
    /// definition replayed from the log after it may make another, new
    /// (`db/ddl.rs`).
    tables: HashMap<(QualifiedName, u32), Vec<u8>>,
    indexes: HashMap<(String, u32), Vec<u8>>,
    made: Vec<QualifiedName>,
    unbuilt: Vec<String>,
    /// \[DESIGN\] (RULES.md D1584) The indexes a definition replayed made
    /// or made again, whose records of their structure, a run of the whole
    /// first, the replay applied after.
    replayed: Vec<String>,
}

/// How a database's files are opened. It holds the options, the lock of
/// the directory, and where the events go.
type Opening<'a> = (&'a OpenOptions, Arc<FileLock>, Arc<dyn Diagnostics>);

/// A service's view of a database's files, and the files beneath it.
type Served<'a> = (&'a Arc<dyn FileSystem>, &'a Arc<dyn FileSystem>);

/// Where a database's files are. It holds the file system, the directory,
/// what they are made of (`db/formats.rs`), the shadowing file system of
/// the tables file, and the options they are opened with.
struct Place<'a> {
    fs: &'a Arc<dyn FileSystem>,
    /// Its files beneath its service's view (RULES.md D4313).
    lasting: &'a Arc<dyn FileSystem>,
    dir: &'a Path,
    layout: FileLayout,
    shadows: Arc<ShadowFileSystem>,
    /// The buffer pool of the data file, and the file in it, once attached.
    data: OnceLock<(Arc<BufferPool>, FileId)>,
    options: &'a OpenOptions,
    /// The lock of its directory, held while it is open.
    held: Arc<FileLock>,
    /// Where the database's events go (RULES.md D40).
    events: Arc<dyn Diagnostics>,
    /// The database's id, its image's, or one made as it is created
    /// (RULES.md D1641).
    database: [u8; DATABASE_ID_BYTES],
    /// The position its image's capture holds through, if it has one. A
    /// batch prepared for a later checkpoint is not its files' (RULES.md
    /// D4040).
    decided: Option<u64>,
}

impl<'a> Place<'a> {
    /// The place in `dir` of `fs`, its files beneath its service's view
    /// `lasting`, of `layout`, opened with `options`, its directory locked
    /// by `held`, its events told to `events`.
    fn new((fs, lasting): Served<'a>, dir: &'a Path, layout: FileLayout, opened: Opening<'a>) -> Place<'a> {
        let shadows = Arc::new(ShadowFileSystem::new(Arc::clone(fs), Arc::clone(&layout.formats.hash)));
        let (options, held, events) = opened;
        Place { fs, lasting, dir, layout, shadows, data: OnceLock::new(), options, held, events, database: made_id(), decided: None }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// It, of the database `image` names, if one does, its files those
    /// the image's checkpoint left (RULES.md D4040).
    fn named(self, image: Option<&Image>) -> Place<'a> {
        let decided = image.map(|image| image.through.0);
        if let Some(through) = decided {
            self.shadows.decide(through);
        }
        Place { database: image.map_or(self.database, |image| image.database), decided, ..self }
    }

    /// It, of the database `id` whose files its directory gave up, if its
    /// mark names one, so the log it keeps names it still (RULES.md D3620).
    fn remade(self, id: Option<[u8; DATABASE_ID_BYTES]>) -> Place<'a> {
        Place { database: id.unwrap_or(self.database), ..self }
    }

    /// It as its stores see it, its log its database's.
    fn store(&self) -> StorePlace<'_> {
        let place = StorePlace::new(self.fs, self.dir, &self.layout.formats).outlasting(self.lasting);
        place.telling(&self.events).owned_by(Owner::log_of(self.database))
    }

    /// The options of the built-in log. Its durability is as it is opened,
    /// and told again once the database is (`Database::apply_settings`).
    fn log_options(&self) -> FileLogOptions {
        let segment_size = self.layout.segment_size;
        FileLogOptions {
            segment_size,
            durability: self.layout.durability,
            pipeline: self.layout.formats.pipeline.clone(),
            buffer: LOG_BUFFER,
            ..FileLogOptions::default()
        }
    }

    /// What the database keeps of its files.
    fn files(&self, catalog: Box<dyn CatalogStore>) -> DatabaseFiles {
        let held = Mutex::new(Some(Arc::clone(&self.held)));
        let dir = (Arc::clone(self.fs), self.dir.to_path_buf());
        let (data, catalog, shadows) = (self.data.get().cloned(), Arc::from(catalog), Arc::clone(&self.shadows));
        let (checkpointer, archived, database) = (Checkpointer::default(), Floor::default(), self.database);
        let unrecorded = Mutex::new(None);
        DatabaseFiles { catalog, data, shadows, checkpointer, held, dir, archived, database, unrecorded }
    }
}

/// \[DESIGN\] The id of a database made now, a random UUID, which its
/// images and its log's segments name (RULES.md D1641).
fn made_id() -> [u8; DATABASE_ID_BYTES] {
    crate::value::types::uuid::generate::random_id()
}

/// Whether a pager file is made or opened.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pagers {
    Create,
    Open,
}

impl Database {
    /// \[DESIGN\] The database kept in directory `dir`, created if there is
    /// none, as the module's documentation describes.
    ///
    /// # Errors
    ///
    /// As `open_files`.
    pub fn open(dir: &Path) -> Result<Database> {
        let db = Database::new();
        let fs = db.file_system()?;
        db.open_files(&fs, dir, &OpenOptions::default())?;
        Ok(db)
    }

    /// \[DESIGN\] Opens the database kept in `dir` of `fs` into this one,
    /// which must hold no schema, log or files yet; engines, index methods
    /// and functions its definitions use are registered first. What it
    /// found.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if this database holds a schema, a log or files; -916 if
    /// a file is not of its kind or malformed; -915 if one cannot be read or
    /// written; the errors of recovery.
    pub fn open_files(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions) -> Result<Opened> {
        // A copy on a store is recovered at its first opening (RULES.md D1539).
        let opened = self.open_copy(fs, dir, options)?.map_or_else(|| self.open_files_to(fs, dir, options, Mode::Serve), Ok)?;
        self.first_kept()?;
        Ok(opened)
    }

    /// `open_files`, to serve or to follow as `mode` says. How it opened is
    /// kept, to open it again in place (`db/standby/reopen.rs`).
    pub(super) fn open_files_to(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions, mode: Mode) -> Result<Opened> {
        self.directory_awaited(&**fs, dir, mode)?;
        let managed = self.first_opened(fs, dir, options)?;
        let opened = self.open_managed(&managed, dir, options, mode)?;
        // Every opening of it after is one in place (RULES.md D3620).
        if let Some(first) = self.opening()? {
            first.opened.store(true, std::sync::atomic::Ordering::Release);
        }
        Ok(opened)
    }

    /// \[DESIGN\] Its first opening of `dir` of `fs` with `options`, kept,
    /// before any file of its state is opened. What `transfer/` staged is
    /// removed. Returns its file manager over `fs`, through which it opens
    /// every file (RULES.md D56), registered and limited.
    pub(super) fn first_opened(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions) -> Result<Arc<dyn FileSystem>> {
        let state = self.snapshot()?;
        let registry = Arc::clone(&state.files);
        registry.telling(self.events());
        // Its bytes on disk counted of the file system it was given (RULES.md D1480).
        registry.count_in(fs, dir);
        let managed: Arc<dyn FileSystem> = Arc::new(FileManager::over(Arc::clone(fs), registry));
        reopening::clear_staged(fs, dir)?;
        self.keep_opening(FirstOpening::first(Arc::clone(&managed), dir.to_path_buf(), options.clone(), state))?;
        Ok(managed)
    }

    /// `open_files`' work, through `fs`, the database's file manager, told
    /// as an event; then the maintenance its tables have due asked for, as
    /// of zones to settle (`rows/zones.rs`).
    pub(super) fn open_managed(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions, mode: Mode) -> Result<Opened> {
        // [DESIGN] RULES.md D3827. The sessions its opening runs are served
        // while it is being opened again, and no other's.
        let _opens = self.opens_here();
        // [DESIGN] RULES.md D3824. Through files of this service's own.
        let served: Arc<dyn FileSystem> = Arc::new(ServedFiles::new(Arc::clone(fs), self.snapshot()?.tx.files_end()));
        let opened = self.noted(self.open_from((&served, fs), dir, options, mode))?;
        // [DESIGN] RULES.md D4201. Whether it was made anew holds across a restart.
        self.settle_mark(&*served, dir, mode)?;
        if matches!(mode, Mode::Serve) {
            self.hybrid_settled()?;
        }
        self.due_at_open()?;
        self.emit(&Event::Opened(opened));
        Ok(opened)
    }

    /// `open_managed`'s work.
    fn open_from(&self, (fs, lasting): Served<'_>, dir: &Path, options: &OpenOptions, mode: Mode) -> Result<Opened> {
        let began = std::time::Instant::now();
        let snapshot = self.snapshot()?;
        if !snapshot.catalog.tables().is_empty()
            || !snapshot.catalog.schemas().is_empty()
            || snapshot.log.is_some()
            || self.files()?.is_some()
        {
            return Err(api("[DESIGN] a database is opened from its files before it holds a schema, a log or files"));
        }
        fs.create_dir_durably(dir)?;
        // Before anything is cleared or opened, so no other has it open.
        let held = Arc::new(fs.lock(&dir.join(LOCK))?);
        let unrecorded = self.unrecorded(&**fs, dir)?;
        // [DESIGN] RULES.md D1480. Its files counted by one walk, the lock held.
        snapshot.files.count_files();
        snapshot.keep_in(fs, dir)?;
        // Its settings given before it opened, of those it reads as it opens.
        let started = snapshot.settings.started();
        // Its catalog is read in whatever registered formats it names. Its
        // own are recorded in it.
        let reading = FileFormats {
            hash: snapshot.checksum_function(&snapshot.settings)?,
            pipeline: Pipeline::none(),
            hashes: snapshot.hashes.clone(),
            encodings: snapshot.encodings.all()?,
        };
        let Some(found) = self.catalog_at(&StorePlace::new(fs, dir, &reading))? else {
            record_if(&**fs, dir, unrecorded)?;
            let place = Place::new((fs, lasting), dir, self.opening_layout(&snapshot, &snapshot.settings)?, (options, held, self.events()));
            snapshot.keep_plugins_in(&place)?;
            return self.create_files(place, &started, mode);
        };
        let image = running::as_left(fs, dir, found.last().map(|record| Image::decode(&record, &snapshot.types)).transpose()?)?;
        let recorded = |name: &str| image.as_ref().and_then(|i| i.snapshot.setting(name)).cloned();
        let values = snapshot.recorded(&recorded)?;
        // The budget the pool is made in, before the definitions are made
        // again, of the settings given before it opened, else those recorded.
        let mut layout = self.opening_layout(&snapshot, &values)?;
        // Its log opened syncing as it last did, until its settings say.
        if let Some(Value::Char(word)) = recorded("LOG.DURABILITY") {
            layout.durability = Durability::of(&word);
        }
        let place = Place::new((fs, lasting), dir, layout, (options, held, self.events())).named(image.as_ref());
        snapshot.keep_plugins_in(&place)?;
        // Read in the encodings its files name; opened again in its own
        // formats, their encodings bound to their arguments (a key's name),
        // as what it records from now on is written through them.
        drop(found);
        let catalog = self.catalog_at(&place.store())?.ok_or_else(|| api("[DESIGN] the catalog went as the database opened"))?;
        let OpenedLog { log, cut } = self.log_at(&place, image.as_ref().map_or(Lsn(0), |i| i.through))?;
        let catalog_read = began.elapsed();
        let (image, opened) = self.reopen_or_recover(&place, image, (&*log, cut), mode)?;
        let imaging = std::time::Instant::now();
        running::begun((fs, dir), (&*catalog, self.snapshot()?.compact_after()), (opened, &image))?;
        let opened = opened.timed(catalog_read, imaging.elapsed());
        self.set_log_opened(log, matches!((opened, mode), (Opened::Recovered(_), Mode::Serve)))?;
        self.attach_files(place.files(catalog))?;
        self.opened(&started, mode)?;
        self.follow_if(mode, (image.through, image.start), &image.covered)?;
        record_if(&**fs, dir, unrecorded).map(|()| opened)
    }

    /// The layout of the files of a database opening, as `values` say, its
    /// pool and budget sized of the limit they give (`opening_sizes`,
    /// RULES.md D3913).
    fn opening_layout(&self, st: &State, values: &Settings) -> Result<FileLayout> {
        let mut layout = st.layout(values)?;
        layout.pool_bytes = self.opening_sizes(st, values)?;
        Ok(layout)
    }

    /// Reopens the database at `place` from `image`, if it was closed
    /// cleanly and its log, opened cutting `cut` bytes, is as the image
    /// left it; else recovers it from `log`. A database stopped before its
    /// first image is made again from the log alone. The image it is now
    /// at, and how it opened.
    fn reopen_or_recover(
        &self,
        place: &Place<'_>,
        image: Option<Image>,
        (log, cut): (&dyn Log, u64),
        mode: Mode,
    ) -> Result<(Image, Opened)> {
        Ok(if let Some(image) = image {
            let clean = image.clean && image.through == log.end() && cut == 0;
            let undo = self.attach_pager(place, Pagers::Open)?;
            let report = self.reopen(&image, log, (mode, &*undo))?;
            if clean { (image, Opened::Reopened) } else { (image, Opened::Recovered(RecoveryReport { cut, ..report.unwrap_or_default() })) }
        } else {
            // Made, but stopped before its first image, so made again. To
            // follow, it starts from nothing, as no record is known committed.
            self.attach_pager(place, Pagers::Create)?;
            place.shadows.commit()?;
            let mut records: Records<'_> = match mode {
                Mode::Serve => log.read_from(Lsn(0)),
                Mode::Follow => Box::new(std::iter::empty()),
            };
            let (report, _) = self.replay(&mut records, Definitions::All)?;
            self.change(State::rebuild_indexes)?;
            let defined = Snapshot::of(&*self.snapshot()?)?;
            (
                Image { through: mode.end(log), start: mode.end(log), snapshot: defined, database: place.database, ..Image::default() },
                Opened::Recovered(RecoveryReport { cut, ..report }),
            )
        })
    }

    /// Once it is opened, its settings fixed at creation are fixed. Those
    /// given before it opened, of those it reads as it does, are set again
    /// over its definitions', untold, as their change was told as they were
    /// given, and unlogged to follow, as its log is the group's (RULES.md
    /// D57). The budget, pool and cache are set as the settings say
    /// (`apply_settings`). Checkpoints come due (`db/background.rs`).
    fn opened(&self, given: &[(String, Value)], mode: Mode) -> Result<()> {
        self.change(|st| {
            st.created = true;
            if matches!(mode, Mode::Serve) {
                st.prune_counters()?;
            }
            Ok(())
        })?;
        for (name, value) in given {
            match mode {
                Mode::Serve => self.set_again(name, value)?,
                Mode::Follow => self.change(|st| st.define_unlogged(name, Some(value)))?,
            }
        }
        self.apply_settings()?;
        // [EXTENSION] RULES.md D3776. A database following holds the records of a branch left open, and keeps none again.
        match mode {
            Mode::Serve => self.keep_branches_again().and_then(|()| self.defer_cut_runs()),
            Mode::Follow => self.snapshot().map(|st| st.tx.branches.leave(Vec::new())),
        }
    }

    /// Makes or opens the data file at `place`, as `how` says, in a buffer
    /// pool, and registers the column and row stores and the index methods
    /// on it. Tables and indexes share one shadowed file, so one commit
    /// holds both. A file made replaces any there.
    fn attach_pager(&self, place: &Place<'_>, how: Pagers) -> Result<Arc<UndoStore>> {
        let (fs, path, hash) = (&*place.shadows, place.path(DATA), Arc::clone(&place.layout.formats.hash));
        let pager = match how {
            Pagers::Create => {
                if fs.exists(&path)? {
                    fs.remove(&path)?;
                }
                Pager::create(fs, &path, hash, place.layout.formats.pipeline.clone(), place.layout.page_size)?
            }
            Pagers::Open => Pager::open(fs, &path, &place.layout.formats.hashes, &place.layout.formats.encodings)?.0,
        };
        let st = self.snapshot()?;
        // [DESIGN] RULES.md D1642. Its pages take their versions from the clock.
        let clock: Arc<crate::txn::Transactions> = Arc::clone(&st.tx);
        pager.set_clock(clock);
        let sizes = (place.layout.pool_bytes, pager.page_size());
        let made =
            BufferPool::in_budget_evicting(&st.memory, sizes, "the buffer pool of the data file", &|n| st.extension_host.eviction.make(n));
        let pool = Arc::new(made?.standing());
        st.ahead.serve(&pool);
        let file = pool.add_pager(Arc::new(pager));
        // A place attaches its data file once, so the cell is empty.
        let _ = place.data.set((Arc::clone(&pool), file));
        // Its batches written kept in memory within a share of the budget
        // (RULES.md D746).
        let undo = UndoStore::batched(undo_log(place)?, place.options.undo_batch).in_budget(&st.memory)?;
        let files = TableFiles::over(Arc::clone(&pool), file, undo).shadowed(Arc::clone(&place.shadows)).segmented(segment_place(place)?);
        let kept = Arc::clone(files.undo());
        // The column store's tables in the row store's files, which its checkpoints keep (RULES.md D31).
        self.register_engine(Box::new(RowStore::columns(files.clone(), TableOptions::default())))?;
        self.register_engine(Box::new(RowStore::new(files, TableOptions::default())))?;
        self.register_index_method(Box::new(BTreeMethod::new(Arc::clone(&pool), file)))?;
        self.register_index_method(Box::new(HashMethod::new(Arc::clone(&pool), file)))?;
        let xml = xml::METHODS.map(|m| XmlMethod::new(m, Arc::clone(&pool), file));
        xml.into_iter().try_for_each(|m| self.register_index_method(Box::new(m)))?;
        self.register_index_method(Box::new(RTreeMethod::new(Arc::clone(&pool), file)))?;
        self.register_index_method(Box::new(JsonMethod::new(Arc::clone(&pool), file)))?;
        self.register_index_method(Box::new(AdjacencyMethod::new(Arc::clone(&pool), file)))?;
        self.register_index_method(Box::new(LabelsMethod::new(Arc::clone(&pool), file)))?;
        self.register_index_method(Box::new(ReachabilityMethod::new(Arc::clone(&pool), file)))?;
        self.register_vector_methods(&pool, file)?;
        let rankings = self.snapshot()?.rankings.closure();
        self.register_index_method(Box::new(FullTextMethod::new(pool, file).with_rankings(rankings)))?;
        Ok(kept)
    }
}
