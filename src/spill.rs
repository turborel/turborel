//! \[DESIGN\] Where operators past their work area (MEMORY.WORK_BYTES) put
//! their rows (RULES.md D38). It is an extension point (`Spill`). Each
//! operator makes an area of its own, reserved of the database's memory
//! budget, and makes in it what it needs.
//!
//! * A table (`SpillTable`) maps byte keys to byte values, a key's values
//!   in the order added. A hash join keeps its right operand in one, and a
//!   set operation the rows of its second operand.
//! * A run (`SpillRun`) holds byte records read back in the order written.
//!   A sort keeps its sorted runs in them, and a pass of grouping the rows
//!   it leaves to the next.
//!
//! A list that spills (`spill/list.rs`) and the sort of byte records
//! (`spill/sort.rs`) are made of runs. A map that spills (`spill/map.rs`)
//! is made of a table.
//!
//! The built-in provider (`spill/paged.rs`) keeps an area in a temporary
//! pager file of its own, through a buffer pool of the area's size, so
//! what does not fit the pool is written to the file as pages are evicted;
//! tables are linear hash tables (`engine/hash.rs`). A plug-in may give
//! others, partitioned or parallel (`Database::set_spill`).
//!
//! Rows and keys are written in self-describing byte forms
//! (`value/codec.rs`, and here). Two keys are the same bytes exactly when
//! the operator would find them equal. A row's large objects
//! and XML values kept apart are named by what keeps them, which its spill
//! holds (`spill/named.rs`).

mod asks;
mod grant;
mod keys;
pub use lobs::TempLobStore;
mod list;
mod lobs;
pub(crate) mod map;
mod named;
mod noted;
pub(crate) mod paged;
mod sort;
#[cfg(test)]
pub(crate) mod testing;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

pub use asks::Asks;
pub use grant::Grant;
pub use keys::{bucket_key, norm_key, norm_row, put_norm, put_norm_approx, put_norm_exact, put_norm_text};
pub use list::{ListItem, ListSpace, Located, SpillList};
pub use named::SpilledLobs;
pub use paged::PagedSpill;
pub use sort::{Sorting, merged_records, sorted_records};

use crate::bytes::Reader;
use crate::disk::encoding::{LivePipeline, Pipeline};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::error::Result;
use crate::hash::HashFunction;
use crate::hash::xxhash::Xxh3Hash;
use crate::memory::MemoryBudget;
use crate::storage::Row;
use crate::value::Value;
use crate::value::codec::{put_row, row};
use crate::value::types::TypeRegistry;

/// \[DESIGN\] The default MEMORY.WORK_BYTES, 256 MiB. It is the most an
/// operator is granted to hold in memory before it spills (`spill/grant.rs`).
pub const DEFAULT_WORK_MEMORY: usize = 256 << 20;

/// \[DESIGN\] What an operator holds before it spills where the budget
/// grants it no more, and what else holds rows apart from operators holds
/// at most (`settings::held_bytes`), 4 MiB.
pub const WORK_FLOOR: usize = 4 << 20;

/// \[DESIGN\] The default SPILL.BATCH_BYTES, 16 KiB. It is the bytes of
/// records a run gathers before it writes them.
pub const DEFAULT_SPILL_BATCH: usize = 16 << 10;

/// \[DESIGN\] What a spill area is asked to be. More may be added, so it
/// is made with `Area::new` and read by its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Area {
    /// The bytes it holds in memory, reserved of the budget.
    pub bytes: usize,
    /// The bytes of records a run gathers before it writes them.
    pub batch: usize,
}

impl Area {
    /// An area of `bytes`, its runs written in batches of `batch` bytes.
    pub fn new(bytes: usize, batch: usize) -> Area {
        Area { bytes, batch }
    }
}

/// Records read back from a run.
pub type Records = Box<dyn Iterator<Item = Result<Vec<u8>>> + Send>;

/// Records read back from a run a batch at a time.
pub type Batches = Box<dyn Iterator<Item = Result<Batch>> + Send>;

/// Records of a run read back together (`SpillRun::into_batches`). Their
/// bytes are in one buffer with where each lies in it, so a reader takes
/// each where it lies rather than as a copy of its own.
#[derive(Debug, Default)]
pub struct Batch {
    bytes: Vec<u8>,
    bounds: Vec<(usize, usize)>,
}

impl Batch {
    /// The records of `bytes` that `bounds` gives, each its start and end.
    pub fn new(bytes: Vec<u8>, bounds: Vec<(usize, usize)>) -> Batch {
        Batch { bytes, bounds }
    }

    /// A batch of one record.
    pub fn one(record: Vec<u8>) -> Batch {
        let end = record.len();
        Batch { bytes: record, bounds: vec![(0, end)] }
    }

    /// How many records it holds.
    pub fn len(&self) -> usize {
        self.bounds.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.bounds.is_empty()
    }

    /// Its record `at`, if it has one there that lies within its bytes.
    pub fn get(&self, at: usize) -> Option<&[u8]> {
        let &(start, end) = self.bounds.get(at)?;
        self.bytes.get(start..end)
    }
}

/// \[DESIGN\] A maker of spill areas. It is an extension point (RULES.md
/// D38), and its contract follows (RULES.md R-SAFE-3).
/// * `area` reserves `area.bytes` of `memory` for the area while it lives.
///   It refuses with SQLCODE -918 if the budget cannot grant them.
/// * An area holds no more memory than that, whatever its tables and runs
///   hold. What does not fit goes to storage, in files of `temp` if it
///   keeps files.
/// * Each part of a file is written through the encodings
///   `TempFiles::pipeline` gives as it is written. This holds of an area
///   made before a change too (RULES.md D48).
/// * Everything an area made is gone once the area and its tables and runs
///   are dropped.
/// * Methods may be called from several threads at once. An area, a table
///   and a run are each used by one thread at a time.
/// * No method calls back into the `Database` (RULES.md R-ERR-4).
pub trait Spill: Send + Sync {
    /// Its name, for messages and its settings.
    fn name(&self) -> &'static str;
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default it has none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// A new area as `area` asks, reserved of `memory`, its files in
    /// `temp`.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant it; its storage's errors.
    fn area(&self, memory: &Arc<MemoryBudget>, temp: &Arc<TempFiles>, area: Area) -> Result<Box<dyn SpillArea>>;
}

/// An area an operator spills to.
pub trait SpillArea: Send {
    /// A new, empty table.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn table(&self) -> Result<Box<dyn SpillTable>>;
    /// A new, empty run.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn run(&self) -> Result<Box<dyn SpillRun>>;
}

/// A table of a spill area. It maps byte keys to byte values of any length,
/// a key's values in the order added.
pub trait SpillTable: Send {
    /// Adds `value` under `key`, after any there.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn insert(&mut self, key: &[u8], value: &[u8]) -> Result<()>;
    /// The values under `key`, in the order added.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn get(&self, key: &[u8]) -> Result<Vec<Vec<u8>>>;
    /// The values under `key`, in the order added, read as they are taken,
    /// so a key of more values than memory holds is read whole. A hash join
    /// needs this when it probes a key that most of its right rows have.
    /// Nothing is added or removed while they are read. By default these
    /// are the values `get` gives.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn values(&self, key: &[u8]) -> Result<Records> {
        Ok(Box::new(self.get(key)?.into_iter().map(Ok)))
    }
    /// Removes the first `value` under `key`, and says whether there was one.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn remove(&mut self, key: &[u8], value: &[u8]) -> Result<bool>;
}

/// A run of a spill area. Its records are read back in the order written.
pub trait SpillRun: Send {
    /// Adds `record` at the end.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn push(&mut self, record: &[u8]) -> Result<()>;
    /// Its records, in order, from the first. No more are pushed after,
    /// and it may be read so again.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn records(&mut self) -> Result<Records>;
    /// Its records, in order, read once. What holds each may be freed as it
    /// is read, so a merge of many passes holds no more than it has still to
    /// read. By default this is `records`.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn into_records(mut self: Box<Self>) -> Result<Records> {
        self.records()
    }
    /// Its records, in order, read once as `into_records` reads them, but a
    /// batch at a time. Each record is read where it lies in its batch, so a
    /// sort's merge is spared a copy of each. By default each record of
    /// `into_records` is a batch of its own.
    ///
    /// # Errors
    ///
    /// Its storage's errors.
    fn into_batches(self: Box<Self>) -> Result<Batches> {
        Ok(Box::new(self.into_records()?.map(|r| r.map(Batch::one))))
    }
}

/// \[DESIGN\] Where a database's operators, and its plug-ins (`Host`), get
/// their spill areas. It holds the spill provider, the directory of their
/// files and the memory budget. Every snapshot of the database shares it.
/// It changes in place when a plug-in replaces the provider or the
/// database is opened from its directory.
pub struct WorkAreas {
    memory: Arc<MemoryBudget>,
    place: RwLock<(Arc<dyn Spill>, Arc<TempFiles>)>,
    /// Whether its operators' grants are held of another's grant, not of
    /// the budget (RULES.md D298).
    covered: bool,
    /// The bytes its grants hold reserved of the budget (RULES.md D683).
    granted: Arc<AtomicUsize>,
    /// What its database's engines tell of a read that made maintenance wanted (`spill/asks.rs`, RULES.md D1212).
    asks: Arc<Asks>,
    /// Whether what spills is encrypted (`WorkAreas::set_encodings`).
    hidden: Arc<AtomicBool>,
}

impl WorkAreas {
    /// The built-in provider's areas, their files in memory, reserved of
    /// `memory` as are their pools (RULES.md D56).
    pub fn new(memory: Arc<MemoryBudget>) -> WorkAreas {
        let files = MemoryFileSystem::within(Arc::clone(&memory), "a spill file");
        let temp = TempFiles::new(Arc::new(files), Path::new("/tmp"));
        let place: RwLock<(Arc<dyn Spill>, Arc<TempFiles>)> = RwLock::new((Arc::new(PagedSpill), Arc::new(temp)));
        WorkAreas { memory, place, covered: false, granted: Arc::default(), asks: Arc::default(), hidden: Arc::default() }
    }

    /// What an engine tells of a read that made maintenance wanted.
    pub fn maintenance(&self) -> &Asks {
        &self.asks
    }

    /// The budget its areas are reserved of, for what is held beside them.
    pub(crate) fn budget(&self) -> &Arc<MemoryBudget> {
        &self.memory
    }

    /// A new area as `area` asks, reserved of the budget.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant it; the provider's errors.
    pub fn area(&self, area: Area) -> Result<Box<dyn SpillArea>> {
        let (spill, temp) = self.place.read().unwrap_or_else(PoisonError::into_inner).clone();
        let made = spill.area(&self.memory, &temp, area)?;
        // [EXTENSION] An area of an operator EXPLAIN ANALYZE counts is noted
        // (RULES.md D620).
        Ok(match crate::noted::noting() {
            Some(notes) => noted::noted(made, notes),
            None => made,
        })
    }

    /// What makes its areas.
    pub(crate) fn spill(&self) -> Arc<dyn Spill> {
        Arc::clone(&self.place.read().unwrap_or_else(PoisonError::into_inner).0)
    }

    /// Makes areas with `spill` from now on.
    pub(crate) fn set_spill(&self, spill: Arc<dyn Spill>) {
        self.place.write().unwrap_or_else(PoisonError::into_inner).0 = spill;
    }

    /// Keeps the files of areas made from now on in `temp`, once the files
    /// left there are removed (`TempFiles::clear`). Their encodings are the
    /// ones before, shared, so a change reaches files made before too.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if they cannot be.
    pub(crate) fn set_temp(&self, mut temp: TempFiles) -> Result<()> {
        temp.clear()?;
        let mut place = self.place.write().unwrap_or_else(PoisonError::into_inner);
        temp.pipeline = Arc::clone(&place.1.pipeline);
        temp.checksum = Arc::clone(&place.1.checksum);
        place.1 = Arc::new(temp);
        Ok(())
    }

    /// Where scratch files are made. A plug-in removes its own when it is
    /// done with them. Any it leaves are cleared with the spill areas' as
    /// the database opens and closes (RULES.md D56).
    pub fn scratch(&self) -> Arc<TempFiles> {
        Arc::clone(&self.place.read().unwrap_or_else(PoisonError::into_inner).1)
    }

    /// Removes the files of spill areas left in its directory, as the
    /// database closes (`TempFiles::clear`).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if one cannot be removed.
    pub(crate) fn clear_temp(&self) -> Result<()> {
        let temp = Arc::clone(&self.place.read().unwrap_or_else(PoisonError::into_inner).1);
        temp.clear()
    }

    /// Writes the pages of areas' files through `pipeline` from now on
    /// (`TempFiles::pipeline`), of areas made before too (RULES.md D48).
    pub(crate) fn set_encodings(&self, pipeline: Pipeline) {
        self.hidden.store(pipeline.confidential(), Ordering::Relaxed);
        let temp = Arc::clone(&self.place.read().unwrap_or_else(PoisonError::into_inner).1);
        temp.pipeline.set(pipeline);
    }

    /// Checksums the pager files of areas made from now on by `hash`,
    /// XXH3-64 on a database's kernels (RULES.md D3840).
    pub(crate) fn use_checksum(&self, hash: Arc<dyn HashFunction>) {
        let temp = Arc::clone(&self.place.read().unwrap_or_else(PoisonError::into_inner).1);
        *temp.checksum.write().unwrap_or_else(PoisonError::into_inner) = hash;
    }

    /// Whether what spills is encrypted, as its encodings were last set: a
    /// compression alone hides nothing (RULES.md D1043).
    pub(crate) fn hidden(&self) -> bool {
        self.hidden.load(Ordering::Relaxed)
    }
}

impl fmt::Debug for WorkAreas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dir = self.place.read().unwrap_or_else(PoisonError::into_inner).1.dir().to_path_buf();
        f.debug_struct("WorkAreas").field("dir", &dir).finish_non_exhaustive()
    }
}

/// \[DESIGN\] Where a database's spill areas keep their files. It is a
/// directory of a file system, and each file is named apart from every
/// other, in this process and others. A database kept in a directory has `tmp/` in it; one
/// in memory has a file system in memory, never the system's temporary
/// directory.
pub struct TempFiles {
    fs: Arc<dyn FileSystem>,
    dir: PathBuf,
    /// The encodings its files pass through (`WorkAreas::set_encodings`).
    pipeline: Arc<LivePipeline>,
    /// What its pager files are checksummed by, XXH3-64, on the database's
    /// kernels once it registers a set (`WorkAreas::use_checksum`, RULES.md
    /// D3840). It is shared as the encodings are.
    checksum: Arc<RwLock<Arc<dyn HashFunction>>>,
    /// Tells these files apart from other databases' of this process.
    prefix: String,
    next: AtomicU64,
}

/// Numbers the `TempFiles` of this process.
static MADE: AtomicU64 = AtomicU64::new(0);

impl TempFiles {
    /// Files in `dir` of `fs`.
    pub fn new(fs: Arc<dyn FileSystem>, dir: &Path) -> TempFiles {
        let prefix = format!("turborel-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let checksum: Arc<dyn HashFunction> = Arc::new(Xxh3Hash);
        TempFiles {
            fs,
            dir: dir.to_path_buf(),
            pipeline: Arc::default(),
            checksum: Arc::new(RwLock::new(checksum)),
            prefix,
            next: AtomicU64::new(0),
        }
    }

    /// \[DESIGN\] The encodings its files are written through, as a spill
    /// provider makes them (RULES.md D48). They are those SPILL.ENCODINGS
    /// names, as a compression. While the database encrypts anything, an
    /// encryption with the process's ephemeral key follows, so what spills
    /// of an encrypted table, or of encrypted files, never reaches the disk
    /// in the clear.
    ///
    /// It changes while files are written. A provider writes each page, or
    /// block, of a file it made before through the one it holds then, as
    /// the built-in one does (`Pager::create_scratch`), so nothing reaches
    /// the disk in the clear once anything is encrypted.
    pub fn pipeline(&self) -> Pipeline {
        self.pipeline.get()
    }

    /// The encodings its files pass through, as they change.
    pub fn live_pipeline(&self) -> &Arc<LivePipeline> {
        &self.pipeline
    }

    /// What a pager file made of it now is checksummed by (RULES.md D3840).
    pub(crate) fn checksum(&self) -> Arc<dyn HashFunction> {
        Arc::clone(&self.checksum.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Its file system.
    pub fn fs(&self) -> &Arc<dyn FileSystem> {
        &self.fs
    }

    /// Its directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Removes whatever is left in its directory, the files of spill areas
    /// a process that stopped before it could left among them
    /// (`clear_dir`). These are the files of a database's own directory,
    /// which one process opens at a time.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the directory cannot be read or an entry removed.
    pub fn clear(&self) -> Result<()> {
        clear_dir(&*self.fs, &self.dir)
    }

    /// The path of a new file, used by no other.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the directory cannot be made.
    pub fn path(&self) -> Result<PathBuf> {
        self.fs.create_dir_all(&self.dir)?;
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        Ok(self.dir.join(format!("{}-{n}.spill", self.prefix)))
    }
}

/// \[DESIGN\] Removes everything in `dir` of `fs`, a directory of scratch
/// files only the database's process writes (RULES.md D3424). Whatever a
/// process before left there, a spill file, a plug-in's scratch file of
/// another name, or a state transfer's staged file, is of no use after it,
/// and would only take room STORAGE.MAX_BYTES counts.
///
/// # Errors
///
/// SQLCODE -915 if the directory cannot be read or an entry removed.
pub(crate) fn clear_dir(fs: &dyn FileSystem, dir: &Path) -> Result<()> {
    if !fs.exists(dir)? {
        return Ok(());
    }
    for path in fs.read_dir(dir)? {
        if fs.read_dir(&path).is_ok() { fs.remove_tree(&path)? } else { fs.remove(&path)? }
    }
    Ok(())
}

/// The bytes `row` holds in memory, near enough to bound an operator's
/// work area by. They are its values and what each holds apart from itself.
pub fn row_bytes(row: &Row) -> usize {
    let values = row.len().saturating_mul(size_of::<Value>());
    let held = row.iter().fold(0usize, |sum, v| sum.saturating_add(heap_bytes(v)));
    values.saturating_add(held).saturating_add(size_of::<Row>())
}

/// The bytes `v` holds apart from itself. These are a string's characters,
/// a bit string's bytes, a plug-in's value's bytes, and a collection's or a
/// row's parts. Parts are counted by every value that shares them, so never
/// too few. The others hold all they have in themselves.
pub fn heap_bytes(v: &Value) -> usize {
    match v {
        Value::Char(s) => s.len(),
        Value::Binary(b) => b.bytes().len(),
        Value::Extension(e) => e.bytes.len(),
        Value::Xml(x) => x.held_bytes(),
        // Its parts, and the octets of those held inline. Never its
        // length, which a source keeps (RULES.md D79).
        Value::Lob(l) => l.held_bytes(),
        Value::Array(parts) | Value::Multiset(parts) | Value::Row(parts) => {
            parts.iter().fold(size_of_val::<[Value]>(parts), |sum, p| sum.saturating_add(heap_bytes(p)))
        }
        // Its type's name, its attributes and its key.
        Value::Structured(s) => {
            let named = s.of.schema.len().saturating_add(s.of.name.len());
            let parts = s.attributes.iter().fold(size_of_val::<[Value]>(&s.attributes), |sum, p| sum.saturating_add(heap_bytes(p)));
            let key = s.key.as_ref().map_or(0, heap_bytes);
            named.saturating_add(parts).saturating_add(key)
        }
        Value::Reference(r) => r.bytes().len(),
        Value::Json(j) => j.bytes().len(),
        Value::Null
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_) => 0,
    }
}

/// The bytes a record holds for each value of a row, room made for them
/// at once. Most values' records are a tag and 20 bytes or fewer
/// (`codec::put_value`), so a record is seldom grown as it is written.
const VALUE_RECORD_BYTES: usize = 24;

/// The bytes of a row's record before its values. They hold their count,
/// a `u32`.
const ROW_HEAD_BYTES: usize = 4;

/// The room to make for a record of `more` bytes, then a row of `values`
/// values (`row_record`), so it is seldom grown as it is written.
pub fn record_room(more: usize, values: usize) -> usize {
    values.saturating_mul(VALUE_RECORD_BYTES).saturating_add(ROW_HEAD_BYTES).saturating_add(more)
}

/// `row` as a record.
pub fn row_record(row: &Row) -> Vec<u8> {
    let mut out = Vec::with_capacity(record_room(0, row.len()));
    put_row(&mut out, row);
    out
}

/// The row of `record`, its values of types beyond the standard found
/// among `types`.
///
/// # Errors
///
/// SQLCODE -916 if it is not a row's record.
pub fn record_row(record: &[u8], types: &TypeRegistry) -> Result<Row> {
    row(&mut Reader::new(record, "spilled row").with_types(types))
}

// Unit tests. A value's normalized key, made in place, is the one made of
// its normalized value (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
