//! \[DESIGN\] The pager (RULES.md D30). It keeps one file of fixed-size
//! pages, read and written in place by number, whose content may be of any
//! length. What does not fit in its page goes to overflow pages, listed by
//! extents (runs of consecutive pages), so it is read with few, large
//! reads. The layer above only ever reads and writes whole contents. The
//! pager allocates and frees pages (`free.rs`). It uses free pages before
//! it grows the file, and shrinks the file when its last pages are free.
//!
//! It knows nothing of what the pages hold, of caching (the buffer pool,
//! above it), or of logging. Two writers of one page are kept apart above
//! it. Torn pages are kept out above it too, because the database's data
//! file is opened on a shadow file system (`shadow.rs`). That changes the
//! file only by a commit, made again whole after a crash. The free list on
//! disk is the one of the last `sync`. After a crash, pages allocated or
//! freed since are as they were then, and the layers above keep the pages
//! that refer to them consistent with that.
//!
//! Every page ends with its number and a digest of its body and number.
//! This catches torn and corrupted pages and writes that landed in the
//! wrong place. The format is in `format.rs`.

mod ahead;
mod captured;
mod format;
mod formats;
mod free;
mod in_use;
mod known;
mod live;
mod named;
mod overflow;
mod sealed;
mod sync;
mod version;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub use captured::Capturing;
pub use format::FORMAT_VERSION;
use format::{KIND_DATA, KIND_NEW, KIND_TRUNK, META_AT, Meta, NONE};
pub use formats::{Behind, Formats};
use free::FreeList;
use live::Encoded;
use named::{Keyed, Named};
pub use version::{PageClock, PageVersion};

use super::encoding::{Encoding, LivePipeline, Pipeline};
use super::features::Features;
use super::io::{DiskFile, Durability, FileSystem, OpenMode, begin_file};
use crate::error::{Code, Result, SqlError};
use crate::hash::HashFunction;
use crate::sync::lock_builtin;

/// \[DESIGN\] The smallest page size, a modern disk sector. The header's
/// fields and its two meta slots take a sector each, so before page 0
/// there are three pages of this size, two of 8 KiB, and one of a larger
/// page (`format.rs`).
pub const MIN_PAGE_SIZE: u32 = 4096;
/// \[DESIGN\] The largest page size, past which a page is more than any
/// structure reads at once.
pub const MAX_PAGE_SIZE: u32 = 64 * 1024;
/// \[DESIGN\] The default page size.
pub const DEFAULT_PAGE_SIZE: u32 = 8 * 1024;
/// \[DESIGN\] Pages zeroed per write when pages are freed, so the writes
/// are large and the buffer bounded.
const ZERO_CHUNK_PAGES: u64 = 128;

/// A page's number. Page `n` is the `n + 1`-th page-sized slot past the
/// file's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageId(pub u64);

/// A run of `count` consecutive pages from `start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    /// Its first page.
    pub start: PageId,
    /// Its pages.
    pub count: u64,
}

/// What opening a pager file found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PagerRecovery {
    /// Pages in the file.
    pub pages: u64,
    /// Of those, free.
    pub free: u64,
    /// Bytes of a partial page at the end, cut off. They are an extension
    /// a crash interrupted.
    pub cut: u64,
}

/// The counters of a pager, for the heuristics above it (RULES.md D30).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PagerCounts {
    /// Pages read with `read`.
    pub reads: u64,
    /// Of those, the pages never written, which are new and hold no
    /// content.
    pub new_reads: u64,
    /// Of those, whose content overflowed.
    pub overflow_reads: u64,
    /// Pages written with `write`.
    pub writes: u64,
    /// Overflow and directory pages written for them.
    pub overflow_pages_written: u64,
    /// Content bytes written with `write`.
    pub content_bytes: u64,
    /// Bytes they took once encoded, fewer with compression.
    pub stored_bytes: u64,
    /// Syncs.
    pub syncs: u64,
    /// Pages read that failed their checksum or held another page's number.
    pub corrupt_reads: u64,
}

/// `PagerCounts`, counted lock-free.
#[derive(Debug, Default)]
struct Counters {
    reads: AtomicU64,
    new_reads: AtomicU64,
    overflow_reads: AtomicU64,
    writes: AtomicU64,
    overflow_pages_written: AtomicU64,
    content_bytes: AtomicU64,
    stored_bytes: AtomicU64,
    syncs: AtomicU64,
    corrupt_reads: AtomicU64,
}

/// Adds `n` to `counter`; it would wrap only after 2^64, which no file reaches.
fn add(counter: &AtomicU64, n: u64) {
    counter.fetch_add(n, Ordering::Relaxed);
}

/// What `sync` keeps between runs.
struct SyncState {
    /// Whether a sync is running; syncs take turns.
    running: bool,
    /// The sequence number of the current meta slot.
    sequence: u64,
    /// The trunk pages of the free list on disk.
    trunk: Vec<Extent>,
}

/// \[DESIGN\] An open pager file. It may be shared between threads. Reads
/// and writes of different pages run at once, and the caller keeps those of
/// one page apart.
pub struct Pager {
    file: Box<dyn DiskFile>,
    path: PathBuf,
    /// The function its pages are checksummed with, keyed as they name
    /// (`named.rs`).
    hash: Keyed,
    /// The encodings each page's content passes through (`live.rs`).
    pipeline: Encoded,
    /// The formats its header names. Every page is in them, or was written
    /// before they changed (`formats.rs`).
    settled: Mutex<Formats>,
    /// Whether the header was settled since the meta slot was last
    /// written, so the next sync writes the slot again, keyed anew.
    resettled: AtomicBool,
    /// The features its header declares, kept as it is written again.
    features: Features,
    page_size: usize,
    free: Mutex<FreeList>,
    /// The pages in use, as the free list says, read with no lock
    /// (`in_use.rs`).
    in_use: in_use::InUse,
    /// Pages written to the file. A page past them reads as new.
    on_file: AtomicU64,
    sync_state: Mutex<SyncState>,
    /// Signalled when a sync ends.
    synced: Condvar,
    counters: Counters,
    /// The overflow of the pages it read or wrote (`known.rs`).
    known: known::Known,
    /// What gives the versions of the pages it writes (`version.rs`).
    clock: OnceLock<Arc<dyn PageClock>>,
}

impl Pager {
    /// Creates a pager file at `path` with pages of `page_size` bytes,
    /// checksummed with `hash`, their content encoded by `pipeline`, and
    /// makes its creation durable.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `page_size` is not a power of two from
    /// `MIN_PAGE_SIZE` to `MAX_PAGE_SIZE`; SQLCODE -915 if the file exists
    /// or cannot be written.
    pub fn create(fs: &dyn FileSystem, path: &Path, hash: Arc<dyn HashFunction>, pipeline: Pipeline, page_size: u32) -> Result<Pager> {
        Pager::made(fs, path, hash, (pipeline, page_size), true)
    }

    /// \[DESIGN\] As `create`, but its creation is not made durable. It is
    /// a scratch file, as a spill area's is. Nothing reads it once its maker
    /// is gone, and a crash leaves it among the temporary files cleared as
    /// the database opens. Its pages pass through the pipeline `pipeline`
    /// holds as each is written (RULES.md D48). Its header names the one it
    /// holds now.
    ///
    /// # Errors
    ///
    /// As `create`'s.
    pub fn create_scratch(
        fs: &dyn FileSystem,
        path: &Path,
        hash: Arc<dyn HashFunction>,
        pipeline: &Arc<LivePipeline>,
        page_size: u32,
    ) -> Result<Pager> {
        let (live, first) = Encoded::live(pipeline);
        let mut pager = Pager::made(fs, path, hash, (first, page_size), false)?;
        pager.pipeline = live;
        Ok(pager)
    }

    /// `create`'s work, made durable if `durable`.
    fn made(
        fs: &dyn FileSystem,
        path: &Path,
        hash: Arc<dyn HashFunction>,
        (pipeline, page_size): (Pipeline, u32),
        durable: bool,
    ) -> Result<Pager> {
        let size = check_page_size(page_size).ok_or_else(|| {
            SqlError::new(
                Code::Api,
                format!("[DESIGN] a page size must be a power of two from {MIN_PAGE_SIZE} to {MAX_PAGE_SIZE} bytes, not {page_size}"),
            )
        })?;
        let file = begin_file(fs, path, &format::header(&*hash, &pipeline, page_size, size), durable)?;
        let settled = Formats { encodings: pipeline.ids(), key: hash.key_name().unwrap_or_default().to_owned() };
        let mut pager = Pager::new(file, path, hash, size);
        pager.pipeline = Encoded::Named(Named::new(pipeline, &[], path));
        pager.settled = Mutex::new(settled);
        Ok(pager)
    }

    /// Opens the pager file at `path`, whose hash function must be among
    /// `hashes` and whose encodings among `encodings`. The free list is that
    /// of the last `sync`. Pages past the pages it knew are free. A partial
    /// page at the end is cut off, durably.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it is not a pager file of this format, or its free
    /// list is damaged. SQLCODE -910 if its hash function or one of its
    /// encodings is not given. SQLCODE -915 if it cannot be read or cut.
    pub fn open(
        fs: &dyn FileSystem,
        path: &Path,
        hashes: &[Arc<dyn HashFunction>],
        encodings: &[Arc<dyn Encoding>],
    ) -> Result<(Pager, PagerRecovery)> {
        let file = fs.open(path, OpenMode::ReadWrite)?;
        let corrupt = |why: &str| SqlError::new(Code::Corrupt, format!("[DESIGN] {} is not a pager file: {why}", path.display()));
        let mut header = vec![0; format::HEADER_BYTES];
        file.read_exact_at(&mut header, 0).map_err(|_| corrupt("it is too short"))?;
        let format::Header { hash, page_size, encodings: ids, key, features } = format::read_header(&header, hashes, path)?;
        let pipeline = Pipeline::resolve(&ids, encodings, path)?;
        let size = check_page_size(page_size).ok_or_else(|| corrupt(&format!("its page size, {page_size}, is not valid")))?;
        let keyed = Keyed::new(hash);
        let meta = META_AT
            .iter()
            .filter_map(|&at| format::decode_meta(&|name| keyed.verifier(name).ok(), &header, at))
            .max_by_key(|m| m.sequence)
            .ok_or_else(|| corrupt("neither meta slot is whole"))?;
        let page = u64::try_from(size).unwrap_or(u64::MAX);
        let first = u64::try_from(format::header_len(size)).unwrap_or(u64::MAX);
        let bytes = file.size()?;
        let on_file = bytes.saturating_sub(first).checked_div(page).unwrap_or_default();
        let whole = on_file.saturating_mul(page).saturating_add(first);
        let cut = bytes.saturating_sub(whole);
        if cut > 0 {
            file.set_size(whole)?;
            file.sync(Durability::Full)?;
        }
        let mut pager = Pager::new(file, path, keyed.current(), size);
        pager.hash = keyed;
        pager.settled = Mutex::new(Formats { encodings: ids, key });
        pager.features = features;
        pager.pipeline = Encoded::Named(Named::new(pipeline, encodings, path));
        *lock_builtin(&pager.free) = FreeList::new(meta.pages);
        pager.in_use.mark(&[Extent { start: PageId(0), count: meta.pages }], true);
        lock_builtin(&pager.sync_state).sequence = meta.sequence;
        pager.on_file.store(on_file, Ordering::Release);
        pager.load_free_list(meta, on_file)?;
        let recovery = PagerRecovery { pages: pager.page_count(), free: pager.free_pages(), cut };
        Ok((pager, recovery))
    }

    /// A pager of an empty file.
    fn new(file: Box<dyn DiskFile>, path: &Path, hash: Arc<dyn HashFunction>, page_size: usize) -> Pager {
        Pager {
            file,
            path: path.to_path_buf(),
            hash: Keyed::new(hash),
            pipeline: Encoded::Named(Named::new(Pipeline::none(), &[], path)),
            settled: Mutex::new(Formats::default()),
            resettled: AtomicBool::new(false),
            features: Features::NONE,
            page_size,
            free: Mutex::new(FreeList::new(0)),
            in_use: in_use::InUse::new(),
            on_file: AtomicU64::new(0),
            sync_state: Mutex::new(SyncState { running: false, sequence: 0, trunk: Vec::new() }),
            synced: Condvar::new(),
            counters: Counters::default(),
            known: known::Known::new(),
            clock: OnceLock::new(),
        }
    }

    /// Loads the free list `meta` names, and frees pages written past the
    /// pages it knew (`on_file` are on file).
    fn load_free_list(&self, meta: Meta, on_file: u64) -> Result<()> {
        let mut runs = Vec::new();
        let mut trunk = Vec::new();
        let mut next = meta.trunk;
        while next != NONE {
            if u64::try_from(trunk.len()).unwrap_or(u64::MAX) >= meta.pages {
                return Err(self.damaged("its free list loops"));
            }
            let body =
                self.read_body(next)?.filter(|b| b.first() == Some(&KIND_TRUNK)).ok_or_else(|| self.damaged("a trunk page is not one"))?;
            let (entries, after) = format::list_entries(&body).ok_or_else(|| self.damaged("a trunk page is malformed"))?;
            trunk.push(Extent { start: PageId(next), count: 1 });
            runs.extend(entries);
            next = after;
        }
        let mut free = lock_builtin(&self.free);
        free.free(&runs).map_err(|why| self.damaged(&format!("its free list is wrong: {why}")))?;
        self.in_use.mark(&runs, false);
        free.grow_free(on_file).map_err(|why| self.damaged(&format!("its free list is wrong: {why}")))?;
        drop(free);
        lock_builtin(&self.sync_state).trunk = trunk;
        Ok(())
    }

    /// The error for a damaged free list.
    fn damaged(&self, why: &str) -> SqlError {
        SqlError::new(Code::Corrupt, format!("[DESIGN] {}: {why}", self.path.display()))
    }

    /// Bytes of each page, trailer included.
    pub fn page_size(&self) -> usize {
        self.page_size
    }

    /// The most content a page holds without overflow pages. It is the
    /// page's body less the room its pipeline's encodings may add
    /// (`Encoding::overhead`), so content of this length, encoded, still
    /// fits.
    pub fn inline_capacity(&self) -> usize {
        self.body_size().saturating_sub(format::DATA_HEADER).saturating_sub(self.pipeline.overhead())
    }

    /// Pages in the file, free ones included.
    pub fn page_count(&self) -> u64 {
        lock_builtin(&self.free).pages()
    }

    /// Free pages.
    pub fn free_pages(&self) -> u64 {
        lock_builtin(&self.free).free_pages()
    }

    /// \[DESIGN\] Pages are written through `pipeline` from now on
    /// (RULES.md D48). Each page names the one it was written through, and
    /// is read by it. A scratch file's is its source's, not set here.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 of a scratch file.
    pub fn set_pipeline(&self, pipeline: Pipeline) -> Result<()> {
        self.pipeline.set(pipeline)
    }

    /// \[DESIGN\] Pages are checksummed with `hash` from now on (RULES.md
    /// D48). It is the file's function keyed by another key, which each
    /// page's trailer names. A page written before is verified with the key
    /// it names (`HashFunction::keyed_by`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `hash` is another function, or is not keyed.
    pub fn set_hash(&self, hash: Arc<dyn HashFunction>) -> Result<()> {
        self.hash.set(hash)
    }

    /// The counters now.
    pub fn counts(&self) -> PagerCounts {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let c = &self.counters;
        PagerCounts {
            reads: get(&c.reads),
            new_reads: get(&c.new_reads),
            overflow_reads: get(&c.overflow_reads),
            writes: get(&c.writes),
            overflow_pages_written: get(&c.overflow_pages_written),
            content_bytes: get(&c.content_bytes),
            stored_bytes: get(&c.stored_bytes),
            syncs: get(&c.syncs),
            corrupt_reads: get(&c.corrupt_reads),
        }
    }
}

impl Pager {
    /// Allocates `count` pages for the layer above. It takes free pages
    /// where there are some, consecutive where it can, and new ones at the
    /// end otherwise. They read as new, with no content, until written. So
    /// they are known to have no overflow pages, because a page freed had
    /// its overflow freed with it and was zeroed.
    pub fn allocate(&self, count: u64) -> Vec<Extent> {
        let extents = self.allocated(count);
        for e in &extents {
            (e.start.0..e.start.0.saturating_add(e.count)).for_each(|id| self.known.set(id, &[]));
        }
        extents
    }

    /// Frees the pages of `extents`, and any overflow pages of their
    /// content. A page that can no longer be read keeps its overflow pages
    /// in use. That is safe, because they are only lost space.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a page is past the end of the file, already free, or
    /// one of the pager's own (overflow, directory or free-list pages).
    /// Nothing is freed then. SQLCODE -915 if a freed page cannot be zeroed.
    pub fn free(&self, extents: &[Extent]) -> Result<()> {
        lock_builtin(&self.free).check(extents).map_err(|why| SqlError::new(Code::Api, format!("[DESIGN] cannot free: {why}")))?;
        let mut all = extents.to_vec();
        for e in extents {
            for id in e.start.0..e.start.0.saturating_add(e.count) {
                if let Some(known) = self.known.of(id) {
                    all.extend(known);
                    continue;
                }
                // A page that can no longer be read is freed without its
                // overflow pages, if any. They are lost space, not damage.
                let Ok(Some(body)) = self.read_body(id) else { continue };
                self.check_data(PageId(id), &body)?;
                all.extend(self.overflow_pages(&body).unwrap_or_default());
            }
        }
        for e in extents {
            (e.start.0..e.start.0.saturating_add(e.count)).for_each(|id| self.known.forget(id));
        }
        self.release(&all)
    }

    /// Zeroes the pages of `extents`, one write per extent, and returns them
    /// to the free list. Zeroed, a page reused later reads as new. Nothing
    /// it held before, such as references to overflow pages since given to
    /// other pages, can be followed, and freed content does not linger.
    fn release(&self, extents: &[Extent]) -> Result<()> {
        self.zero_all(extents)?;
        self.freed(extents).map_err(|why| SqlError::new(Code::Api, format!("[DESIGN] cannot free: {why}")))
    }

    /// Zeroes the pages of `extents`.
    fn zero_all(&self, extents: &[Extent]) -> Result<()> {
        for e in extents {
            self.zero(*e)?;
        }
        Ok(())
    }

    /// Zeroes the pages of `e` that are on file, `ZERO_CHUNK_PAGES` per
    /// write. It makes no more zeros than they need, because a spilled run
    /// frees one page at a time.
    fn zero(&self, e: Extent) -> Result<()> {
        let end = e.start.0.saturating_add(e.count).min(self.on_file.load(Ordering::Acquire));
        let mut at = e.start.0;
        while at < end {
            let pages = end.saturating_sub(at).min(ZERO_CHUNK_PAGES);
            let len = usize::try_from(pages).unwrap_or_default().saturating_mul(self.page_size);
            self.file.write_all_at(&vec![0; len], self.offset(at)?)?;
            at = at.saturating_add(pages);
        }
        Ok(())
    }

    /// Reads the content of page `id` into `content`, replacing what it
    /// held. The content comes from the page, and from its overflow pages if
    /// it has any, decoded by the file's pipeline. A page never written has
    /// no content.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the page is not allocated, or is one of the pager's
    /// own. SQLCODE -916 if a page fails its checksum, holds another page's
    /// number, or is malformed. SQLCODE -915 if the file cannot be read.
    pub fn read(&self, id: PageId, content: &mut Vec<u8>) -> Result<()> {
        self.read_from(id, PageVersion::NONE, content)
    }

    /// `read`'s work, the page refused if its version is before `floor`
    /// (`version.rs`).
    ///
    /// \[DESIGN\] RULES.md D3841. The page is read into `content`'s own
    /// buffer, the frame's that a pool reuses, and checked there. A plain
    /// page whose content it holds whole has its content moved to the
    /// buffer's front, so a miss allocates nothing and copies the page once
    /// from the file. Any other page is loaded from that buffer as before.
    fn read_from(&self, id: PageId, floor: PageVersion, content: &mut Vec<u8>) -> Result<()> {
        self.check_in_use(id)?;
        add(&self.counters.reads, 1);
        if !self.read_body_into(id.0, floor, content)? {
            add(&self.counters.new_reads, 1);
            self.known.set(id.0, &[]);
            return Ok(());
        }
        self.check_data(id, content)?;
        let header = format::data_header(content).ok_or_else(|| self.damaged("a data page is malformed"))?;
        // With no directory its overflow is known without reading anything
        // else. It is none, or only what the page lists itself.
        if header.directory == NONE {
            self.known.set(id.0, &header.extents);
        }
        let plain = self.pipeline.plain(&header.ids);
        if plain && let Some(inline) = format::inline_whole(&header, content.len()) {
            let len = inline.len();
            content.copy_within(inline, 0);
            content.truncate(len);
            return Ok(());
        }
        let mut body = std::mem::take(content);
        if plain {
            return self.load(&body, content);
        }
        let mut stored = Vec::new();
        self.load(&body, &mut stored)?;
        let decoded = self.pipeline.decode(id.0, &header.ids, &stored)?;
        // The buffer the page was read into holds the decoded content.
        body.clear();
        body.extend_from_slice(&decoded);
        *content = body;
        Ok(())
    }

    /// Writes `content`, of any length, as the content of page `id`, in
    /// place, encoded by the file's pipeline. What does not fit goes to
    /// overflow pages allocated here, and the page's old overflow pages are
    /// freed. It is durable after `sync`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the page is not allocated, or is one of the pager's
    /// own. SQLCODE -915 if a write fails. The page is then as it was, or
    /// torn, and no new page stays allocated.
    pub fn write(&self, id: PageId, content: &[u8]) -> Result<()> {
        self.check_in_use(id)?;
        // The old overflow pages, if the old page can be read. A page that
        // cannot be read is torn and being repaired, so its overflow pages,
        // if any, stay in use.
        let old = match self.known.of(id.0) {
            Some(known) => known,
            None => match self.read_body(id.0) {
                Ok(Some(body)) => {
                    self.check_data(id, &body)?;
                    self.overflow_pages(&body).unwrap_or_default()
                }
                Ok(None) | Err(_) => Vec::new(),
            },
        };
        let (ids, stored) = self.pipeline.encode(id.0, content)?;
        let (body, allocated) = self.store(&stored, &ids)?;
        let mut sealed = Vec::with_capacity(self.page_size);
        self.seal(id.0, &body, &mut sealed);
        if let Err(e) = self.write_run(id.0, &sealed) {
            // It may be torn, so it is read before it is written again.
            self.known.forget(id.0);
            // Nothing refers to the new overflow pages. If they cannot be
            // released they stay in use, as lost space, not damage.
            let _ = self.release(&allocated);
            return Err(e);
        }
        self.known.set(id.0, &allocated);
        add(&self.counters.writes, 1);
        add(&self.counters.content_bytes, u64::try_from(content.len()).unwrap_or(u64::MAX));
        add(&self.counters.stored_bytes, u64::try_from(stored.len()).unwrap_or(u64::MAX));
        // Nothing refers to the old overflow pages any longer.
        self.release(&old)
    }

    /// Checks that `body`, read as page `id`, is a data page.
    fn check_data(&self, id: PageId, body: &[u8]) -> Result<()> {
        match body.first() {
            Some(&KIND_DATA | &KIND_NEW) => Ok(()),
            kind => Err(SqlError::new(
                Code::Api,
                format!("[DESIGN] page {} of {} is one of the pager's own (kind {kind:?}), not content", id.0, self.path.display()),
            )),
        }
    }
}

/// `page_size` as a buffer size, if it is a power of two from
/// `MIN_PAGE_SIZE` to `MAX_PAGE_SIZE`.
fn check_page_size(page_size: u32) -> Option<usize> {
    let valid = page_size.is_power_of_two() && (MIN_PAGE_SIZE..=MAX_PAGE_SIZE).contains(&page_size);
    valid.then(|| usize::try_from(page_size).ok()).flatten()
}
