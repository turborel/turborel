//! \[DESIGN\] The buffer pool (RULES.md D30). A fixed number of frames in
//! memory cache the contents of pages, and the payloads of blocks, of any
//! number of registered files. Pager files are read and written through
//! it. A written page is dirty until the pool writes it back, on `flush`
//! or `sync` or when its frame is wanted for another page. Block files are
//! cached for reading only. Blocks never change once written, and appends
//! go to the block manager directly.
//!
//! A page is used through a guard. `read` gives a shared latch and `write`
//! an exclusive one. Both keep the frame from eviction while held. A
//! thread must not latch a page it already holds.
//!
//! A read that hits writes only its frame's latch (`hits.rs`). It finds the
//! frame through a table of hints read without a lock, and checks under
//! the latch that the frame holds the page. The latch itself keeps the
//! frame, because an eviction takes it exclusively. A wrong hint or a busy
//! frame sends the read the locked way, through the page table's shard and
//! a pin. Which frame is evicted is an extension point (`Eviction`), and
//! CLOCK is built in. A scan reads ahead the pages it will want next
//! (`pool/ahead.rs`), within a bounded share of the frames. Its database's
//! read-ahead job reads them while the scan goes on (`ahead.rs`). In a
//! pool no database serves, the scan reads them in its own thread.
//!
//! No lock is held during I/O, nor during a call into the eviction policy
//! (RULES.md R-ERR-4). A frame being filled or emptied is marked loading,
//! and threads wanting its page wait for it on a condition variable.

mod ahead;
mod copies;
mod eviction;
mod grown;
mod hits;
mod noted;
mod owned;
mod policy;
mod pool;
mod sources;
mod tally;
mod versions;

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

pub use ahead::{Ahead, AheadReader};
pub use eviction::{Clock, Eviction};
pub use noted::FrameNote;
pub use owned::Owned;
pub use policy::{DEFAULT_SAMPLE, EVICTED_KEPT, NEUTRAL, Policy, RANGES, Range, Report, Sampled, Table, Weighted};
pub use policy::{EvictionSlot, MakeEviction};
pub use pool::{Capture, READ_AHEAD_PAGES};
pub use tally::Tally;
pub use versions::Stamp;

use super::block::BlockFile;
use super::encoding::Pipeline;
use super::pager::{Formats, PageId, Pager};
use crate::error::{Code, Result, SqlError};
use crate::hash::HashFunction;
use crate::hash::xxhash::Xxh3Map;
use crate::memory::{Reservation, Undoing};
use crate::sync::{Signal, lock_builtin};

/// A file registered with a pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId(pub u32);

/// A page of a pager file, or a block of a block file, in a pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    /// Its file.
    pub file: FileId,
    /// Its page number or block id.
    pub id: u64,
}

/// A file the pool caches.
#[derive(Clone)]
enum Source {
    Pages(Arc<Pager>),
    Blocks(Arc<BlockFile>),
    /// A block file its owner holds, read while it does (RULES.md D1146).
    Held(std::sync::Weak<BlockFile>),
}

/// The counters of a pool, for the heuristics above it (RULES.md D30).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolCounts {
    /// Pages or blocks found in the pool.
    pub hits: u64,
    /// Pages or blocks read into it.
    pub misses: u64,
    /// Of the hits, those that waited for another thread to read the page.
    pub waits: u64,
    /// Frames given up to another page.
    pub evictions: u64,
    /// Dirty pages written back.
    pub write_backs: u64,
    /// Pages read ahead of a scan (`BufferPool::read_ahead`,
    /// `BufferPool::ahead_of`, `BufferPool::ahead_pages`).
    pub read_ahead: u64,
    /// Rounds a claim of a frame, or a free of a page, slept waiting for
    /// frames held for a moment (`claim.rs`). Public as the pool's other
    /// counts are, not behind `test-hooks`, though tests are what wait on
    /// it (RULES.md R-DEV-6).
    pub held_waits: u64,
}

/// The counters of the rarer events. Hits are counted by thread
/// (`hits.rs`), and waits per shard.
#[derive(Debug, Default)]
struct Counters {
    misses: AtomicU64,
    evictions: AtomicU64,
    write_backs: AtomicU64,
    read_ahead: AtomicU64,
    held_waits: AtomicU64,
}

/// \[DESIGN\] Shards of the page table, so threads hitting different pages
/// lock different shards. Fewer let threads collide, and more no longer
/// stay in a thread's cache.
const SHARDS: usize = 256;

/// One shard of the page table, with its count of the holds that waited
/// for a frame, alone on its cache lines so shards used by different
/// threads never share one. Hits are counted by thread (`hits.rs`).
#[repr(align(128))]
#[derive(Default)]
struct Shard {
    frames: RwLock<Xxh3Map<Key, usize>>,
    waits: AtomicU64,
}

/// Adds 1 to `counter`. It would wrap only after 2^64, which no pool
/// reaches.
fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

/// A page read in, not held, counted in `misses` and on the thread's
/// meter, for its statement (RULES.md D2541).
fn missed(misses: &AtomicU64) {
    count(misses);
    crate::threads::meter::missed();
}

/// \[DESIGN\] How long an undo waits for a frame of a pool whose every
/// frame is held (`all_held`) before it is refused.
const UNDO_WAITS: Duration = Duration::from_secs(10);

/// \[DESIGN\] RULES.md D38. A page is wanted while all `frames` are held,
/// and a claim's waits for frames busy only for a moment are over
/// (`claim.rs`). The page is refused, because the pool knows no statement
/// to bound a wait by. Threads that each hold pages while they wait for
/// one more would wait for each other. An undo (`Undoing`) is never
/// refused for want of memory, so it gets `Ok` to try again a moment
/// later. It waits so for up to `bound` from when it first found every
/// frame held (`waited`). The threads holding the frames are refused and
/// let go, or end what they do, and an undo holds a few pages at most.
///
/// # Errors
///
/// SQLCODE -918 if the pool is too small for the work. For an undo, the
/// error comes once it has waited `bound`.
fn all_held(frames: usize, waited: &mut Option<Instant>, bound: Duration) -> Result<()> {
    if Undoing::active() && waited.get_or_insert_with(Instant::now).elapsed() < bound {
        std::thread::sleep(Duration::from_millis(1));
        return Ok(());
    }
    Err(SqlError::new(
        Code::Resources,
        format!(
            "[DESIGN] RULES.md D38: all {frames} frames of the buffer pool are held at once: it is too small for the work (STORAGE.POOL_BYTES, or MEMORY.WORK_BYTES for a spill area)"
        ),
    ))
}

/// One frame. It keeps the page it holds, its pins, whether it is dirty,
/// whether it is being filled or emptied, and its content behind the
/// page's latch. Its page changes only under the page table's shard lock
/// and the latch held exclusively, so either keeps it as it is. It sits
/// alone on its cache lines, because every read of its page writes the
/// latch, and a frame's readers should not slow its neighbour's.
#[repr(align(128))]
struct Frame {
    /// Its index in the pool's frames.
    index: usize,
    /// The page's file, plus one; 0 for none.
    key_file: AtomicU64,
    /// The page's number or block id.
    key_id: AtomicU64,
    pins: AtomicUsize,
    dirty: AtomicBool,
    /// Whether it is on the pool's list of frames made dirty
    /// (`pool/dirty.rs`), so it is put there once until a flush takes it.
    listed: AtomicBool,
    /// Whether a checkpoint's capture owes its page as it is. It changes
    /// only under the latch (`pool/capture.rs`).
    owed: AtomicBool,
    /// Set while the frame is filled or emptied. A reader waits, then
    /// checks that it holds the page wanted. Read without a lock on every
    /// hit.
    loading: AtomicBool,
    /// Guards waiting for `loading` to clear.
    waiting: Mutex<()>,
    changed: Signal,
    content: RwLock<Vec<u8>>,
    /// Moved on each time its latch is taken exclusively, before what
    /// holds it changes the content or the page. A copy taken under the
    /// latch is current while this reads the same (`versions.rs`, RULES.md
    /// D502).
    version: AtomicU64,
    /// Whether a writer owns its page, and how many wait to, and have
    /// waited since the count was cleared (`owned.rs`, RULES.md D503).
    owned: AtomicBool,
    owners_waiting: AtomicU32,
    contended: AtomicU32,
}

impl Frame {
    fn empty(index: usize) -> Frame {
        Frame {
            index,
            key_file: AtomicU64::new(0),
            key_id: AtomicU64::new(0),
            pins: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
            listed: AtomicBool::new(false),
            owed: AtomicBool::new(false),
            loading: AtomicBool::new(false),
            waiting: Mutex::new(()),
            changed: Signal::default(),
            content: RwLock::new(Vec::new()),
            version: AtomicU64::new(0),
            owned: AtomicBool::new(false),
            owners_waiting: AtomicU32::new(0),
            contended: AtomicU32::new(0),
        }
    }

    /// Its content, latched exclusively, its version moved on.
    fn latched(&self) -> RwLockWriteGuard<'_, Vec<u8>> {
        let latch = self.content.write().unwrap_or_else(PoisonError::into_inner);
        self.version.fetch_add(1, Ordering::SeqCst);
        latch
    }

    /// Marks the frame filled or emptied, and wakes those waiting for it.
    fn ready(&self) {
        let _waiting = lock_builtin(&self.waiting);
        self.loading.store(false, Ordering::Release);
        self.changed.notify_all();
    }

    /// Waits until the frame is not loading, and says whether it had to
    /// wait.
    fn settled(&self) -> bool {
        if !self.loading.load(Ordering::Acquire) {
            return false;
        }
        let mut waiting = lock_builtin(&self.waiting);
        while self.loading.load(Ordering::Acquire) {
            waiting = self.changed.wait(waiting).unwrap_or_else(PoisonError::into_inner);
        }
        true
    }

    /// The key of the page it holds.
    #[inline]
    fn key(&self) -> Option<Key> {
        let file = self.key_file.load(Ordering::Acquire).checked_sub(1)?;
        Some(Key { file: FileId(u32::try_from(file).ok()?), id: self.key_id.load(Ordering::Acquire) })
    }

    /// Makes `key` the page it holds, under its shard's lock and its latch.
    fn set_key(&self, key: Option<Key>) {
        self.key_id.store(key.map_or(0, |k| k.id), Ordering::Release);
        self.key_file.store(key.map_or(0, |k| u64::from(k.file.0).saturating_add(1)), Ordering::Release);
    }
}

/// \[DESIGN\] A buffer pool. It may be shared between threads.
pub struct BufferPool {
    /// Its frames, grown in place (`grown.rs`). Those at `usable` and past
    /// are let go as nothing holds them (`pool/resize.rs`, RULES.md D2521).
    frames: grown::Grown<Frame>,
    /// The frames it may fill, STORAGE.POOL_BYTES's share now.
    usable: AtomicUsize,
    /// What its size moves with, and its frames let go (`pool/resize.rs`).
    sized: pool::Sized,
    /// The page table, by shard. A frame is evicted only under the shard
    /// of the page it holds. It is pinned under that shard, or under its own
    /// latch when its hint finds it (`hits.rs`).
    shards: Vec<Shard>,
    /// Frames holding no page. Taken after a shard's lock, never before.
    empty: Mutex<Vec<usize>>,
    sources: sources::Sources,
    eviction: Box<dyn Eviction>,
    counters: Counters,
    /// Where each page's frame was last found, by the page's hash
    /// (`hits.rs`), read without a lock.
    hints: hits::Hints,
    /// The pages it reads ahead at once (`pool/ahead.rs`).
    read_ahead_pages: AtomicUsize,
    /// Its number, its own among the process's pools (`versions.rs`).
    number: u64,
    /// Copies of its pages at a version, kept once for every thread that
    /// keeps one (`copies.rs`).
    copies: copies::Copies,
    /// The pages its scans asked to be read ahead, not yet read, and what
    /// reads them (`ahead.rs`).
    queued: pool::Queued,
    /// The frames made dirty since a flush took them, so a flush visits
    /// those, never every frame (`pool/dirty.rs`).
    dirtied: pool::Dirtied,
    /// The checkpoint's capture under way, if one is (`pool/capture.rs`).
    owed: pool::Owed,
    /// Its share of the database's memory budget, if it was made in one,
    /// held while it lives and given back as it is dropped.
    reservation: Mutex<Option<Reservation>>,
}

/// A pin on a frame, released when dropped.
struct Pin<'a>(&'a Frame);

impl Drop for Pin<'_> {
    fn drop(&mut self) {
        self.0.pins.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A page held for reading, its content under a shared latch. The latch
/// is declared, and so released, before the pin, so a frame is never
/// evicted while latched.
pub struct PageRef<'a> {
    content: RwLockReadGuard<'a, Vec<u8>>,
    /// The frame (`versions.rs`).
    frame: &'a Frame,
    /// None for a page found by its hint, as the latch keeps the frame.
    _pin: Option<Pin<'a>>,
}

/// A page held for writing, its content under an exclusive latch released
/// before the pin as for `PageRef`. The page is dirty from the moment it
/// is held.
pub struct PageMut<'a> {
    content: RwLockWriteGuard<'a, Vec<u8>>,
    _pin: Pin<'a>,
}

impl Deref for PageRef<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.content
    }
}

impl Deref for PageMut<'_> {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        &self.content
    }
}

impl DerefMut for PageMut<'_> {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        &mut self.content
    }
}

impl BufferPool {
    /// \[DESIGN\] Pages of pager file `file` are written through `pipeline`
    /// from now on, their checksums made with `hash` if it is keyed
    /// (RULES.md D48, `Pager::set_pipeline`, `Pager::set_hash`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file, or the
    /// pager refuses.
    pub fn set_formats(&self, file: FileId, pipeline: Pipeline, hash: Arc<dyn HashFunction>) -> Result<()> {
        let pager = self.pager(file)?;
        pager.set_pipeline(pipeline)?;
        if hash.keyed() {
            pager.set_hash(hash)?;
        }
        Ok(())
    }

    /// \[DESIGN\] The formats pager file `file`'s pages take now, and
    /// those its header names, which every page is in once it is settled
    /// (RULES.md D48, `Pager::current_formats`, `Pager::settled_formats`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file.
    pub fn formats_of(&self, file: FileId) -> Result<(Formats, Formats)> {
        let pager = self.pager(file)?;
        Ok((pager.current_formats(), pager.settled_formats()))
    }

    /// \[DESIGN\] A step of the sweep writing pager file `file`'s pages
    /// again in its current formats (RULES.md D48). It looks at `count`
    /// pages from `from` (`Pager::behind`). It holds each page still in
    /// other formats for writing, unchanged, so the page and its overflow
    /// pages are written back in the current ones, as any page held is. It
    /// returns the page to look at next, or the file's page count once every
    /// page was looked at, and the pages held.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file; the errors
    /// of reading the pages, or of holding one (SQLCODE -918 if every
    /// frame is held).
    pub fn rewrite_behind(&self, file: FileId, from: u64, count: u64) -> Result<(u64, u64)> {
        let behind = self.pager(file)?.behind(from, count)?;
        for id in &behind.again {
            drop(self.write(file, PageId(*id))?);
        }
        Ok((behind.next, u64::try_from(behind.again.len()).unwrap_or(u64::MAX)))
    }

    /// \[DESIGN\] Settles pager file `file` in `target`, the formats the
    /// sweep found every page in. Its header is written again naming them
    /// (`Pager::settle`), and the result says whether it was. The pool's
    /// dirty pages are written back first, so the file is wholly in them
    /// once synced.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file; the
    /// pager's.
    pub fn settle_formats(&self, file: FileId, target: &Formats) -> Result<bool> {
        let pager = self.pager(file)?;
        self.flush()?;
        pager.settle(target)
    }

    /// Pages in pager file `file`, free ones included, and the bytes of
    /// each.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file.
    pub fn page_count(&self, file: FileId) -> Result<(u64, usize)> {
        let pager = self.pager(file)?;
        Ok((pager.page_count(), pager.page_size()))
    }

    /// The pages of pager file `file` in use, not free. These are what its
    /// tables and indexes take, which share the pool.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file.
    pub fn pages_in_use(&self, file: FileId) -> Result<u64> {
        let pager = self.pager(file)?;
        Ok(pager.page_count().saturating_sub(pager.free_pages()))
    }
}

// Unit tests of an undo waiting for a frame, a flush visiting the frames
// made dirty, and a page read taking the buffer of the page it replaces
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::disk::encoding::Pipeline;
    use crate::disk::memory::MemoryFileSystem;
    use crate::hash::HashFunction;
    use crate::hash::crc::{CRC32_ISCSI, Crc};

    /// Verifies: [DESIGN] RULES.md D19, D38. With every frame of a pool
    /// held, a page is refused at once (SQLCODE -918). An undo waits for a
    /// frame and is given the one let go. It is refused too once it has
    /// waited its bound.
    #[test]
    fn an_undo_waits_for_a_frame() {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/p"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(1, Box::new(Clock::new(1))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let a = pool.new_page(file).map(|(id, _)| id).unwrap();
        // Written, so pinned, as a read that hits by its hint is not.
        let held = pool.write(file, a).unwrap();
        assert_eq!(pool.new_page(file).err().map(|e| e.code), Some(Code::Resources), "refused at once");
        std::thread::scope(|threads| {
            let undo = threads.spawn(|| {
                let _undoing = Undoing::begin();
                pool.new_page(file).map(|(id, _)| id)
            });
            std::thread::sleep(Duration::from_millis(20));
            drop(held);
            assert!(undo.join().unwrap().is_ok(), "given the frame let go");
        });
        let _undoing = Undoing::begin();
        let mut waited = None;
        assert!(all_held(1, &mut waited, Duration::from_secs(1)).is_ok(), "to try again");
        assert_eq!(all_held(1, &mut waited, Duration::ZERO).err().map(|e| e.code), Some(Code::Resources), "past its bound");
    }

    /// Verifies: [DESIGN] RULES.md D30. A flush visits the frames made
    /// dirty since the last, as many in a pool of 65536 frames as in one of
    /// 16, and never every frame. A page written twice is visited once, a
    /// flush with nothing written visits none, and every page made dirty
    /// is written back. Regression test (R-TEST-7). A flush at every
    /// checkpoint looked at each frame of the pool, a cost that grew with
    /// STORAGE.POOL_BYTES and not with the pages written.
    #[test]
    fn a_flush_visits_only_the_frames_made_dirty() {
        let visits = |frames: usize| {
            let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
            let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/p"), hash, Pipeline::none(), 4096).unwrap();
            let pool = BufferPool::new(frames, Box::new(Clock::new(frames))).unwrap();
            let file = pool.add_pager(Arc::new(pager));
            let page = |n: u8| {
                let (id, mut held) = pool.new_page(file).unwrap();
                held.push(n);
                id
            };
            let ids: Vec<_> = (0..3_u8).map(page).collect();
            let first = pool.flush_visiting().unwrap();
            let idle = pool.flush_visiting().unwrap();
            pool.write(file, ids[1]).unwrap().push(7);
            pool.write(file, ids[1]).unwrap().push(8);
            let again = pool.flush_visiting().unwrap();
            (first, idle, again, pool.counts().write_backs)
        };
        assert_eq!(visits(16), (3, 0, 1, 4), "three made, none, one written twice");
        assert_eq!(visits(1_usize << 16_u32), visits(16), "the same however many frames");
    }

    /// Verifies: [DESIGN] RULES.md D30. A page made dirty while a flush
    /// runs on another thread is written back by that flush or listed for
    /// the next, and never lost. After both flushes every page written
    /// holds its last content in the file.
    #[test]
    fn pages_written_during_a_flush_are_never_lost() {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Arc::new(Pager::create(&MemoryFileSystem::new(), Path::new("/p"), hash, Pipeline::none(), 4096).unwrap());
        let pool = BufferPool::new(64, Box::new(Clock::new(64))).unwrap();
        let file = pool.add_pager(Arc::clone(&pager));
        let ids: Vec<_> = (0..32_u8).map(|_| pool.new_page(file).unwrap().0).collect();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                (0..50_u8).for_each(|round| write_all(&pool, file, &ids, round));
            });
            for _ in 0..50_u8 {
                pool.flush().unwrap();
            }
        });
        pool.flush().unwrap();
        for id in &ids {
            let mut read = Vec::new();
            pager.read(*id, &mut read).unwrap();
            assert_eq!(read, vec![49_u8; 8], "page {} as last written", id.0);
        }
    }

    /// Writes `round` as the content of each of pages `ids` of `file`.
    fn write_all(pool: &BufferPool, file: FileId, ids: &[PageId], round: u8) {
        for id in ids {
            *pool.write(file, *id).unwrap() = vec![round; 8];
        }
    }

    /// Verifies: [DESIGN] RULES.md D474. A page read into a frame takes
    /// the buffer of the page it held, written back first. The content
    /// read is the new page's whole, in the old page's buffer. The page it
    /// held, read again, is its own whole.
    #[test]
    fn a_page_read_takes_the_buffer_of_the_page_it_replaces() {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/p"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(1, Box::new(Clock::new(1))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let page = |fill: u8, len: usize| {
            let (id, mut held) = pool.new_page(file).unwrap();
            held.extend(std::iter::repeat_n(fill, len));
            id
        };
        let (a, b) = (page(7, 3000), page(9, 2000));
        let at = pool.read(file, a.0).unwrap().as_ptr();
        let read = pool.read(file, b.0).unwrap();
        assert_eq!((read.len(), read.iter().all(|&v| v == 9)), (2000, true), "read whole, written back");
        assert_eq!(read.as_ptr(), at, "in the buffer of the page it replaced");
        drop(read);
        let again = pool.read(file, a.0).unwrap();
        assert_eq!((again.len(), again.iter().all(|&v| v == 7)), (3000, true), "longer than the buffer it took");
    }
}
