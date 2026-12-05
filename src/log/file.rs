//! \[DESIGN\] `FileLog` (RULES.md D25, D30). It is a log in a directory of
//! segments, each a block file, the next begun as the current one reaches
//! the segment size. A position holds the segment's number in its high bits
//! and the record's block id in its low `OFFSET_BITS`. So positions sort in
//! log order. No segment is begun past `LAST_SEGMENT`, and the last one
//! takes no record past its size, so positions never stop rising unseen
//! (RULES.md D1628).
//!
//! Appends go to the current segment through the block manager, several
//! threads at once. Beginning a segment waits for the appends still writing
//! to the old one, then syncs and seals it. No lock is held during the I/O
//! (RULES.md R-ERR-4). Syncs are grouped. One thread syncs while the others
//! wait, and finds their records durable too.
//!
//! On open, the segments are opened in order (`open.rs`). Those before the
//! position known durable are taken unchecked. A torn end is cut off, so a
//! segment cut short ends the log and the segments after it are removed. A
//! last segment a crash left half made holds no record and is removed. A
//! missing segment between two others is refused as corruption. So are
//! valid blocks after invalid bytes that show no interrupted write, and the
//! log is then left unchanged.
//!
//! A segment that cannot be begun leaves the current one growing past the
//! segment size, and its appends go on. The failure is told to the sink the
//! log is given (`telling`), once until a segment is begun again (RULES.md
//! D56). The next rotation makes again a segment a failed one left half made.
//!
//! A failed sync fails every later `sync`, and is told to the sink. What it
//! was to make durable may be lost. A sync of the same file tried again may
//! succeed without it, because some systems forget a failed write once they
//! report it. So no record appended before is ever claimed durable after it
//! (RULES.md D25). The database stops taking changes at the next sync.
//!
//! Its durability (LOG.DURABILITY, RULES.md D25, D36) may change while it is
//! open (`Log::set_durability`), and holds at once. Each sync from then on
//! syncs as it says, and `Durability::None` syncs nothing. Each segment begun
//! after is made as it says. Only a sync that syncs claims records durable.
//! So the first sync after a change from `None` first syncs the segments
//! sealed unsynced and their directory. Every record before it is then
//! durable, as `Log::sync` promises.
//!
//! Its formats (STORAGE.CHECKSUM_KEY, STORAGE.ENCODINGS, RULES.md D48) may
//! change while it is open too (`Log::set_formats`). A segment in them is
//! asked for at each append until one is begun. So a record after the change
//! may still go to a segment of the formats before. Each segment names its
//! own formats and is read as written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use super::{Log, LogCapabilities, Lsn, Records};
use crate::diagnostics::{Diagnostics, NoDiagnostics};
use crate::disk::block::{BlockFile, BlockOptions, HEADER_LEN};
use crate::disk::encoding::{Encoding, Pipeline};
use crate::disk::io::{Durability, FileSystem};
use crate::error::{Code, Result, SqlError};
use crate::hash::HashFunction;
use crate::sync::{Signal, lock_builtin};

mod buffered;
mod open;
mod positions;
mod reader;
mod segments;

pub use buffered::LOG_BUFFER;
pub use positions::{LAST_SEGMENT, OFFSET_BITS};
use positions::{OFFSET_MASK, lsn, segment_name, segment_number, spent, split};
use reader::Reader;

/// \[DESIGN\] The default size at which a segment is ended.
pub const DEFAULT_SEGMENT_SIZE: u64 = 64 * 1024 * 1024;
/// \[DESIGN\] The bytes a segment keeps written with zeros past its
/// records by default (`BlockOptions::ahead`). So a commit's sync carries
/// no growth of the file. A megabyte holds some thousands of small records
/// between refills, and is as many zeros at most to scan on open or to cut
/// when the segment is sealed. It is never more than the segment size.
pub const DEFAULT_FILL_AHEAD: u64 = 1024 * 1024;
/// \[DESIGN\] The smallest segment size allowed, a few blocks at least.
pub const MIN_SEGMENT_SIZE: u64 = 4096;
/// \[DESIGN\] The largest segment size, 2 GiB, half of what a position's
/// block id bits hold (RULES.md D1628). The other half takes the records
/// appended past the size while the next segment is begun, at least 31 of
/// the largest a block holds (`DEFAULT_MAX_BLOCK`), and a segment is never
/// written past `OFFSET_MASK` (`BlockOptions::limit`).
pub const MAX_SEGMENT_SIZE: u64 = 1 << (OFFSET_BITS - 1);
/// \[DESIGN\] The durability a file log syncs with by default, and the
/// default of LOG.DURABILITY. It syncs the data and what reading it back
/// needs, enough for a record synced to be read after a crash.
pub const DEFAULT_DURABILITY: Durability = Durability::Data;

/// How a file log behaves.
#[derive(Clone)]
pub struct FileLogOptions {
    /// Bytes after which a segment is ended and the next begun.
    pub segment_size: u64,
    /// How durable `sync` makes records as the log is made or opened.
    /// `Log::set_durability` changes it while it is open.
    pub durability: Durability,
    /// The encodings records pass through (RULES.md D30).
    pub pipeline: Pipeline,
    /// The block files' options.
    pub blocks: BlockOptions,
    /// \[DESIGN\] The bytes of records a segment holds in memory before
    /// it writes them, 0 for none (`buffered.rs`, RULES.md D921).
    pub buffer: usize,
}

impl Default for FileLogOptions {
    fn default() -> Self {
        FileLogOptions {
            segment_size: DEFAULT_SEGMENT_SIZE,
            durability: DEFAULT_DURABILITY,
            pipeline: Pipeline::none(),
            blocks: BlockOptions { ahead: DEFAULT_FILL_AHEAD, ..BlockOptions::default() },
            buffer: 0,
        }
    }
}

/// What opening a file log found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogRecovery {
    /// Segments in the log.
    pub segments: u64,
    /// The position after the last record.
    pub end: Lsn,
    /// Bytes cut from the ends of segments, which are writes a crash interrupted.
    pub cut: u64,
}

/// One segment, with its block file, the appends writing to it, and how far
/// it is durable.
struct Segment {
    number: u64,
    blocks: BlockFile,
    /// Appends that took this segment and have not finished.
    in_flight: AtomicUsize,
    /// The lock `drained` is waited on under.
    idle: Mutex<()>,
    /// Signalled as the last append in flight finishes.
    drained: Signal,
    /// Every block before this offset is durable.
    durable_end: AtomicU64,
    /// Whether it was ended, all its appends finished, and synced.
    sealed: AtomicBool,
}

/// The counters of a file log, for the heuristics above it (RULES.md D30).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogCounts {
    /// Records appended.
    pub appends: u64,
    /// Record bytes appended.
    pub appended_bytes: u64,
    /// Calls to `sync` that needed a sync.
    pub sync_requests: u64,
    /// Syncs of a segment done, fewer than the requests when grouped.
    pub syncs: u64,
    /// Segments begun after the first.
    pub rotations: u64,
}

/// The counters `LogCounts` reads.
#[derive(Debug, Default)]
struct Counters {
    appends: AtomicU64,
    appended_bytes: AtomicU64,
    sync_requests: AtomicU64,
    syncs: AtomicU64,
    rotations: AtomicU64,
}

/// Adds `n` to `counter`. It would wrap only after 2^64, which no log reaches.
fn add(counter: &AtomicU64, n: u64) {
    counter.fetch_add(n, Ordering::Relaxed);
}

/// \[DESIGN\] A log in a directory of block-file segments.
pub struct FileLog {
    fs: Arc<dyn FileSystem>,
    dir: PathBuf,
    /// What the next segment is checksummed with and encoded through
    /// (`Log::set_formats`).
    formats: Mutex<(Arc<dyn HashFunction>, Pipeline)>,
    /// Whether a segment is begun before the next record appended, as the
    /// formats changed (`rotate_for_formats`).
    rotate_asked: AtomicBool,
    options: FileLogOptions,
    /// How durable its syncs make records now (`durability_code`).
    durability: AtomicU8,
    /// Whether a segment's entry in its directory may not be durable, as of
    /// one made, or found as it was opened, while its durability was `None`.
    entries_unsynced: AtomicBool,
    /// Whether a segment's file was removed since its directory was last
    /// synced (`truncate_before`, RULES.md D848).
    removals_unsynced: AtomicBool,
    /// Segments numbered below it were removed by its truncation, so a
    /// position in one was given and needs no sync (RULES.md D3470).
    truncated: AtomicU64,
    /// The segment appends go to.
    active: RwLock<Arc<Segment>>,
    /// Every segment not truncated, by number.
    segments: Mutex<BTreeMap<u64, Arc<Segment>>>,
    /// Whether a thread is beginning a segment.
    rotating: AtomicBool,
    /// Whether a thread is syncing for a group. The others wait on `synced`.
    syncing: Mutex<bool>,
    synced: Signal,
    counters: Counters,
    /// Where a failure it goes on past is told.
    events: Arc<dyn Diagnostics>,
    /// Whether a rotation's failure was told since one last succeeded.
    told: AtomicBool,
    /// The failure of a sync, once one failed. Every later sync fails.
    failure: Mutex<Option<SqlError>>,
}

/// `durability` as `FileLog::durability` keeps it.
fn durability_code(durability: Durability) -> u8 {
    match durability {
        Durability::None => 0,
        Durability::Data => 1,
        Durability::Full => 2,
    }
}

/// The durability `FileLog::durability` keeps as `code`.
fn durability_of(code: u8) -> Durability {
    match code {
        0 => Durability::None,
        1 => Durability::Data,
        _ => Durability::Full,
    }
}

impl Segment {
    fn new(number: u64, blocks: BlockFile) -> Arc<Segment> {
        Arc::new(Segment {
            number,
            blocks,
            in_flight: AtomicUsize::new(0),
            idle: Mutex::new(()),
            drained: Signal::default(),
            durable_end: AtomicU64::new(HEADER_LEN),
            sealed: AtomicBool::new(false),
        })
    }

    /// Whether it is sealed and every block of it durable. A seal of it then
    /// has nothing to do.
    fn settled(&self) -> bool {
        self.sealed.load(Ordering::Acquire) && self.durable_end.load(Ordering::Acquire) >= self.blocks.end().0
    }

    /// Records that an append taking it finished, waking a thread waiting
    /// for its appends to drain.
    fn finished(&self) {
        if self.in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _idle = lock_builtin(&self.idle);
            self.drained.notify_all();
        }
    }

    /// Waits until no append is writing to it.
    fn drain(&self) {
        let mut idle = lock_builtin(&self.idle);
        while self.in_flight.load(Ordering::Acquire) > 0 {
            idle = self.drained.wait(idle).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl FileLog {
    /// Whether directory `dir` of `fs` holds a log, which is a segment of one.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the directory cannot be read.
    pub fn exists(fs: &dyn FileSystem, dir: &Path) -> Result<bool> {
        Ok(fs.exists(dir)? && fs.read_dir(dir)?.iter().any(|p| segment_number(p).is_some()))
    }

    /// Creates a log in directory `dir`, made if missing, which must hold no
    /// segment, with its first segment.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the segment size is out of range or `dir` holds a
    /// segment already. SQLCODE -915 if the segment cannot be created.
    pub fn create(fs: Arc<dyn FileSystem>, dir: &Path, hash: Arc<dyn HashFunction>, options: FileLogOptions) -> Result<FileLog> {
        FileLog::create_at(fs, dir, (hash, options), 0)
    }

    /// \[EXTENSION\] As `create`, its first segment numbered `first`, so
    /// every position it gives is past those of segments before. A log
    /// restored from a backup goes on from where the records it was
    /// recovered with ended (RULES.md D164).
    ///
    /// # Errors
    ///
    /// As `create`'s. SQLCODE -915 if `first` is past `LAST_SEGMENT`.
    pub fn create_at(
        fs: Arc<dyn FileSystem>,
        dir: &Path,
        (hash, options): (Arc<dyn HashFunction>, FileLogOptions),
        first: u64,
    ) -> Result<FileLog> {
        check_segment_size(options.segment_size)?;
        if first > LAST_SEGMENT {
            return Err(spent(dir));
        }
        match options.durability {
            Durability::None => fs.create_dir_all(dir)?,
            Durability::Data | Durability::Full => fs.create_dir_durably(dir)?,
        }
        if fs.read_dir(dir)?.iter().any(|p| segment_number(p).is_some()) {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] {} already holds a log", dir.display())));
        }
        let blocks = segment_file(
            &*fs,
            &dir.join(segment_name(first)),
            (Arc::clone(&hash), options.pipeline.clone()),
            (&options, options.durability),
        )?;
        FileLog::over(fs, dir, hash, options, vec![Segment::new(first, blocks)])
    }

    /// Opens the log in directory `dir`, whose hash function must be among
    /// `hashes` and encodings among `encodings`, and recovers it.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if a segment is missing between others, is not a block
    /// file, or is damaged (`open_through`). SQLCODE -910 if `dir` holds no
    /// log, or a hash function or encoding is not given. SQLCODE -915 if a
    /// segment cannot be read.
    pub fn open(
        fs: Arc<dyn FileSystem>,
        dir: &Path,
        hashes: &[Arc<dyn HashFunction>],
        encodings: &[Arc<dyn Encoding>],
        options: FileLogOptions,
    ) -> Result<(FileLog, LogRecovery)> {
        FileLog::open_through(fs, dir, (hashes, encodings), options, Lsn(0))
    }

    /// The log over `segments`, the last one current.
    fn over(
        fs: Arc<dyn FileSystem>,
        dir: &Path,
        hash: Arc<dyn HashFunction>,
        options: FileLogOptions,
        segments: Vec<Arc<Segment>>,
    ) -> Result<FileLog> {
        let active =
            segments.last().map(Arc::clone).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] {} holds no log", dir.display())))?;
        let unsynced = options.durability == Durability::None;
        Ok(FileLog {
            fs,
            dir: dir.to_path_buf(),
            formats: Mutex::new((hash, options.pipeline.clone())),
            rotate_asked: AtomicBool::new(false),
            durability: AtomicU8::new(durability_code(options.durability)),
            entries_unsynced: AtomicBool::new(unsynced),
            removals_unsynced: AtomicBool::new(false),
            truncated: AtomicU64::new(0),
            options,
            active: RwLock::new(active),
            segments: Mutex::new(segments.into_iter().map(|s| (s.number, s)).collect()),
            rotating: AtomicBool::new(false),
            syncing: Mutex::new(false),
            synced: Signal::default(),
            counters: Counters::default(),
            events: Arc::new(NoDiagnostics),
            told: AtomicBool::new(false),
            failure: Mutex::new(None),
        })
    }

    /// The log, telling `events` of the failures it goes on past. Those are a
    /// segment that cannot be begun, or synced as it is sealed.
    #[must_use]
    pub fn telling(self, events: Arc<dyn Diagnostics>) -> FileLog {
        FileLog { events, ..self }
    }

    /// The counters now.
    pub fn counts(&self) -> LogCounts {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let c = &self.counters;
        LogCounts {
            appends: get(&c.appends),
            appended_bytes: get(&c.appended_bytes),
            sync_requests: get(&c.sync_requests),
            syncs: get(&c.syncs),
            rotations: get(&c.rotations),
        }
    }

    /// How durable its syncs make records now.
    pub(super) fn durability(&self) -> Durability {
        durability_of(self.durability.load(Ordering::Acquire))
    }

    /// The segment numbered `number`, if it is kept.
    fn segment(&self, number: u64) -> Option<Arc<Segment>> {
        lock_builtin(&self.segments).get(&number).map(Arc::clone)
    }

    /// The current segment, counted as taken by an append before the lock
    /// on it is released, so a rotation that replaces it waits for the
    /// append.
    fn take_active(&self) -> Arc<Segment> {
        let active = self.active.read().unwrap_or_else(PoisonError::into_inner);
        active.in_flight.fetch_add(1, Ordering::AcqRel);
        Arc::clone(&active)
    }
}

/// A new segment's block file at `path`, of `options`, its creation synced
/// unless the log syncs nothing now (`Durability::None`).
fn segment_file(
    fs: &dyn FileSystem,
    path: &Path,
    (hash, pipeline): (Arc<dyn HashFunction>, Pipeline),
    (options, durability): (&FileLogOptions, Durability),
) -> Result<BlockFile> {
    let blocks = segment_blocks(options);
    let fs = &buffered::Buffering { fs, bytes: options.buffer };
    match durability {
        Durability::None => BlockFile::create_unsynced(fs, path, hash, pipeline, blocks),
        Durability::Data | Durability::Full => BlockFile::create(fs, path, hash, pipeline, blocks),
    }
}

/// The block files' options of a log of `options`. Zeros are filled ahead
/// no further than a segment's size.
/// No block of a segment starts or ends past what a position's block id
/// bits hold (RULES.md D1628).
fn segment_blocks(options: &FileLogOptions) -> BlockOptions {
    BlockOptions {
        ahead: options.blocks.ahead.min(options.segment_size),
        ahead_once_synced: options.buffer > 0,
        limit: options.blocks.limit.min(OFFSET_MASK),
        ..options.blocks
    }
}

/// Checks that a segment size is in range, else SQLCODE -910.
fn check_segment_size(size: u64) -> Result<()> {
    if (MIN_SEGMENT_SIZE..=MAX_SEGMENT_SIZE).contains(&size) {
        return Ok(());
    }
    Err(SqlError::new(Code::Api, format!("[DESIGN] a log segment must be from {MIN_SEGMENT_SIZE} to {MAX_SEGMENT_SIZE} bytes, not {size}")))
}

impl Log for FileLog {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: self.durability() != Durability::None }
    }

    fn set_durability(&self, durability: Durability) {
        self.durability.store(durability_code(durability), Ordering::Release);
    }

    /// The segments in other formats than the next is begun in.
    fn formats_behind(&self) -> u64 {
        let (hash, pipeline) = lock_builtin(&self.formats).clone();
        let behind = lock_builtin(&self.segments)
            .values()
            .filter(|s| s.blocks.hash().key_name() != hash.key_name() || s.blocks.pipeline().ids() != pipeline.ids())
            .count();
        u64::try_from(behind).unwrap_or(u64::MAX)
    }

    /// A segment in them is begun before the next record appended.
    fn set_formats(&self, hash: Arc<dyn HashFunction>, pipeline: Pipeline) {
        self.formats_from_now(hash, pipeline);
    }

    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let (number, id) = self.on_active(|blocks| blocks.append(record), 1, record.len())?;
        Ok(lsn(number, id))
    }

    fn append_all(&self, records: &[Vec<u8>]) -> Result<Vec<Lsn>> {
        self.append_records(records.iter().map(Vec::as_slice))
    }

    /// Framed from the parts where they are (RULES.md D1146).
    fn append_parts(&self, parts: &[&[u8]]) -> Result<Lsn> {
        let bytes = parts.iter().fold(0_usize, |sum, p| sum.saturating_add(p.len()));
        let (number, id) = self.on_active(|blocks| blocks.append_parts(parts), 1, bytes)?;
        Ok(lsn(number, id))
    }

    /// Framed from the buffer the run is held in (RULES.md D882).
    fn append_run(&self, bytes: &[u8], ends: &[usize]) -> Result<Vec<Lsn>> {
        self.append_records(super::run_records(bytes, ends))
    }

    fn sync(&self, through: Lsn) -> Result<()> {
        self.sync_reached(through).map(|_| ())
    }

    fn buffers(&self) -> bool {
        self.options.buffer > 0
    }

    fn write_buffered(&self) -> Result<()> {
        self.write_held()
    }

    /// The group's sync reaches the end of the segment's blocks as they were
    /// when it began, past `through`. A log syncing nothing claims just past
    /// `through`, because it claims nothing durable.
    fn sync_reached(&self, through: Lsn) -> Result<Lsn> {
        self.healthy()?;
        let (number, id) = split(through);
        let kept = self.segment(number);
        // [DESIGN] RULES.md D3470. A segment truncated away was sealed and
        // lay behind a position its truncater made durable, so its records
        // are as durable as the log makes any. A commit's sync may still
        // come after, from a writer that appended before the truncation.
        if kept.is_none() && number < self.truncated.load(Ordering::Acquire) {
            return Ok(Lsn(through.0.saturating_add(1)));
        }
        let segment = kept.filter(|s| id < s.blocks.end()).ok_or_else(|| {
            SqlError::new(Code::Api, format!("[DESIGN] the log in {} has no record at position {}", self.dir.display(), through.0))
        })?;
        // Earlier segments are synced when sealed, so this seals any not yet
        // sealed. One sealed and synced is passed over under the lock, so a
        // sync costs nothing for each segment the log keeps.
        let unsettled = |(_, s): &(&u64, &Arc<Segment>)| !s.settled();
        let earlier: Vec<Arc<Segment>> =
            lock_builtin(&self.segments).range(..number).filter(unsettled).map(|(_, s)| Arc::clone(s)).collect();
        for older in earlier {
            self.seal(&older)?;
        }
        let durability = self.durability();
        // A log syncing nothing claims nothing durable. The records it holds
        // are written all the same (RULES.md D921).
        if durability == Durability::None {
            return self.write_held().map(|()| Lsn(through.0.saturating_add(1)));
        }
        self.sync_entries(number)?;
        self.sync_through(&segment, id, durability).map(|end| lsn(number, end))
    }

    fn read_from(&self, from: Lsn) -> Records<'_> {
        Box::new(Reader::new(self, from))
    }

    /// As the default, with its record not copied out of the reader. An undo
    /// store reads its older versions one record at a time.
    fn read_at(&self, at: Lsn) -> Result<Option<Vec<u8>>> {
        let mut reader = Reader::new(self, at);
        Ok(reader.step().transpose()?.filter(|&found| found == at).map(|_| reader.taken()))
    }

    fn truncate_before(&self, before: Lsn) -> Result<()> {
        let (number, _) = split(before);
        let removable: Vec<u64> =
            lock_builtin(&self.segments).range(..number).filter(|(_, s)| s.sealed.load(Ordering::Acquire)).map(|(&n, _)| n).collect();
        for n in removable {
            // The file goes first. If it cannot be removed, the segment stays
            // readable, rather than its records being lost to readers.
            self.fs.remove(&self.dir.join(segment_name(n)))?;
            // It is counted truncated before it leaves the map, so a sync
            // finds it in one or the other.
            self.truncated.fetch_max(n.saturating_add(1), Ordering::AcqRel);
            lock_builtin(&self.segments).remove(&n);
            self.removals_unsynced.store(true, Ordering::Release);
        }
        // [DESIGN] RULES.md D848. The directory is synced only for a removal
        // not yet synced. So a truncation that removes nothing, as most of a
        // row store's collections do, costs no sync. The flag is taken
        // before the sync, so a removal made meanwhile is synced by it or by
        // the next. A failed sync leaves its removals to the next.
        if !self.removals_unsynced.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        // A log syncing nothing does not sync its removals either.
        let synced = match self.durability() {
            Durability::None => Err(None),
            Durability::Data | Durability::Full => self.fs.sync_dir(&self.dir).map_err(Some),
        };
        synced.or_else(|failed| {
            self.removals_unsynced.store(true, Ordering::Release);
            failed.map_or(Ok(()), Err)
        })
    }

    fn end(&self) -> Lsn {
        let active = self.active.read().unwrap_or_else(PoisonError::into_inner);
        lsn(active.number, active.blocks.end())
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        segments::distance(from, to, self.options.segment_size)
    }
}
