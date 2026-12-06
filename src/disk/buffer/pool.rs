//! \[DESIGN\] The buffer pool's operations (RULES.md D30). They register
//! files, hold pages, fill frames on a miss, evict, write back and sync.
//!
//! The page table is sharded by page. A frame is pinned under the shard of
//! the page it holds, locked shared, so threads reading one page, such as a
//! tree's root, pin it at once. A frame found by its hint is pinned under
//! its latch held shared instead (`hits.rs`).
//!
//! A frame is claimed for another page under the shards of both pages,
//! locked exclusively in shard order. The claim latches it exclusively
//! without waiting, because a read that hit by its hint holds its latch but
//! no pin. It checks under that latch that the frame is still unpinned
//! (`claim.rs` says how a claim treats frames held). The frame is then
//! marked loading. The old page's content is written back and the new one
//! read with no lock held.
//!
//! A dirty old page stays mapped to the frame until it is written back.
//! A thread wanting it then waits for the frame rather than reading the
//! file's older copy. A thread that waited for a frame checks that it holds
//! the page it wanted, and tries again if not. So a load or a write-back
//! that fails need only put the frame back as it was.

use std::mem;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

mod ahead;
mod capture;
mod claim;
mod dirty;
mod passing;
mod resize;

pub(super) use ahead::Queued;
pub use ahead::READ_AHEAD_PAGES;
pub use capture::Capture;
pub(super) use capture::Owed;
pub(super) use dirty::Dirtied;
pub(super) use resize::Sized;

use super::hits::Kept;
use super::{BufferPool, Clock, Counters, Eviction, FileId, Frame, Key, PageMut, PageRef, Pin, PoolCounts, SHARDS, Shard, Source, count};
use crate::disk::block::{BlockFile, BlockId};
use crate::disk::pager::{Extent, PageId, Pager, PagerCounts};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::Xxh3Map;
use crate::memory::MemoryBudget;
use crate::sync::lock_builtin;

/// A shard's map of pages to frames, locked exclusively.
type Map<'a> = RwLockWriteGuard<'a, Xxh3Map<Key, usize>>;

/// A frame's content, latched exclusively.
type Latch<'a> = RwLockWriteGuard<'a, Vec<u8>>;

/// Locks a shard's map exclusively. The pool holds it over no plug-in
/// call, so a poisoned one is used as it is.
fn write_map(map: &RwLock<Xxh3Map<Key, usize>>) -> Map<'_> {
    map.write().unwrap_or_else(PoisonError::into_inner)
}

/// \[DESIGN\] The largest buffer of a page emptied from a frame that is
/// kept for the page read into it (RULES.md D474). A page read so
/// allocates and frees no buffer. A larger buffer, of a page with an
/// overflow, is let go.
const REUSED_BYTES: usize = 64 * 1024;

/// How a claimed frame is filled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fill {
    /// With its page's content, read from its file.
    Read,
    /// With no content, for a page just allocated.
    Empty,
}

/// \[DESIGN\] (RULES.md D460) A page's shard is picked by the top eight
/// bits of XXH3-64 of its file and page numbers (`Words::pair`), one of
/// 256 shards, so neighbouring pages and equal page numbers of different
/// files spread alike.
const SHARD_SHIFT: u32 = 56;

/// A frame claimed for a page. It keeps the frame's index and the page it
/// held, if that page must be written back because it was dirty or owed to
/// a checkpoint's capture (`capture.rs`), and which of the two. It also
/// keeps whether the frame held a page evicted for this one, or was empty
/// (RULES.md D1230).
#[derive(Clone, Copy)]
struct Claim {
    frame: usize,
    write_back: Option<Key>,
    owed: bool,
    evicted: bool,
}

impl BufferPool {
    /// A pool of `frames` frames, evicting by `eviction`, which must have
    /// been made for that many frames.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `frames` is 0.
    pub fn new(frames: usize, eviction: Box<dyn Eviction>) -> Result<BufferPool> {
        if frames == 0 {
            return Err(SqlError::new(Code::Api, "[DESIGN] a buffer pool needs at least one frame"));
        }
        Ok(BufferPool {
            frames: super::grown::Grown::new(frames, Frame::empty),
            usable: AtomicUsize::new(frames),
            sized: Sized::default(),
            shards: (0..SHARDS).map(|_| Shard::default()).collect(),
            empty: Mutex::new((0..frames).rev().collect()),
            sources: super::sources::Sources::new(),
            eviction,
            counters: Counters::default(),
            hints: super::hits::Hints::new(frames),
            read_ahead_pages: AtomicUsize::new(READ_AHEAD_PAGES),
            number: super::versions::next_pool(),
            queued: Queued::default(),
            dirtied: Dirtied::default(),
            owed: Owed::default(),
            reservation: Mutex::new(None),
        })
    }

    /// \[DESIGN\] A pool of `bytes` of pages of `page_size` bytes, evicting
    /// by CLOCK. It has as many frames as they fill, and at least one. Its
    /// frames' pages are reserved of `budget` while it lives (RULES.md D38),
    /// as held by `what`.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant them; -910 if `page_size` is 0.
    pub fn in_budget(budget: &Arc<MemoryBudget>, sizes: (usize, usize), what: &str) -> Result<BufferPool> {
        BufferPool::in_budget_evicting(budget, sizes, what, &|frames| Box::new(Clock::new(frames)))
    }

    /// \[DESIGN\] As `in_budget`, evicting by what `eviction` makes for
    /// its frames (RULES.md D283).
    ///
    /// # Errors
    ///
    /// As `in_budget`.
    pub fn in_budget_evicting(
        budget: &Arc<MemoryBudget>,
        (bytes, page_size): (usize, usize),
        what: &str,
        eviction: &dyn Fn(usize) -> Box<dyn Eviction>,
    ) -> Result<BufferPool> {
        let frames = bytes.checked_div(page_size).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a page has at least one byte"))?.max(1);
        let reservation = budget.reserve(frames.saturating_mul(page_size), what)?;
        let pool = BufferPool::new(frames, eviction(frames))?;
        Ok(BufferPool { reservation: Mutex::new(Some(reservation)), sized: Sized::of(page_size), ..pool })
    }

    /// The pool, its reservation standing while the database is open
    /// (RULES.md D683). It is a database's pool, not a statement's spill
    /// area's.
    #[must_use]
    pub fn standing(mut self) -> BufferPool {
        if let Some(held) = self.reservation.get_mut().unwrap_or_else(PoisonError::into_inner) {
            held.stand();
        }
        self
    }

    /// Registers a pager file, read and written through the pool.
    pub fn add_pager(&self, pager: Arc<Pager>) -> FileId {
        self.add(Source::Pages(pager))
    }

    /// Registers a block file, read through the pool.
    pub fn add_blocks(&self, blocks: Arc<BlockFile>) -> FileId {
        self.add(Source::Blocks(blocks))
    }

    /// Registers a block file read through the pool while its owner holds
    /// it. Once it is dropped, its file is closed and a read of it is
    /// refused (RULES.md D1146).
    pub fn add_held_blocks(&self, blocks: &Arc<BlockFile>) -> FileId {
        self.add(Source::Held(Arc::downgrade(blocks)))
    }

    /// A file past the most a pool registers (`sources.rs`) is given a
    /// number no file has, so every use of it is refused.
    fn add(&self, source: Source) -> FileId {
        self.sources.add(source).unwrap_or(FileId(u32::MAX))
    }

    /// The file registered as `file`, found with no lock (`sources.rs`).
    fn source(&self, file: FileId) -> Result<&Source> {
        self.sources
            .get(file)
            .ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no file {} is registered with the buffer pool", file.0)))
    }

    /// The block file registered as `file`, if it is one (RULES.md D1146).
    pub(super) fn blocks(&self, file: FileId) -> Option<Arc<BlockFile>> {
        match self.source(file) {
            Ok(Source::Blocks(blocks)) => Some(Arc::clone(blocks)),
            Ok(Source::Held(held)) => held.upgrade(),
            Ok(Source::Pages(_)) | Err(_) => None,
        }
    }

    /// The pager file registered as `file`.
    pub(super) fn pager(&self, file: FileId) -> Result<&Arc<Pager>> {
        match self.source(file)? {
            Source::Pages(pager) => Ok(pager),
            Source::Blocks(_) | Source::Held(_) => {
                Err(SqlError::new(Code::Api, format!("[DESIGN] file {} is a block file: its blocks are only read", file.0)))
            }
        }
    }

    /// The most content a page of pager file `file` holds without overflow
    /// pages, for structures that size their nodes to a page.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file.
    pub fn capacity(&self, file: FileId) -> Result<usize> {
        Ok(self.pager(file)?.inline_capacity())
    }

    /// The counters of pager file `file` (RULES.md D810).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file.
    pub fn pager_counts(&self, file: FileId) -> Result<PagerCounts> {
        Ok(self.pager(file)?.counts())
    }

    /// Frames in the pool, those it may fill now (`resize.rs`).
    pub fn frames(&self) -> usize {
        self.usable.load(Ordering::Acquire)
    }

    /// The counters now.
    pub fn counts(&self) -> PoolCounts {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let c = &self.counters;
        let sum = |each: fn(&Shard) -> &AtomicU64| self.shards.iter().fold(0_u64, |n, s| n.saturating_add(get(each(s))));
        PoolCounts {
            hits: self.hints.hits(),
            misses: get(&c.misses),
            waits: sum(|s| &s.waits),
            evictions: get(&c.evictions),
            write_backs: get(&c.write_backs),
            read_ahead: get(&c.read_ahead),
            held_waits: get(&c.held_waits),
        }
    }

    /// The shard of `key`'s page.
    fn shard_of(key: Key) -> usize {
        let hash = super::hits::Hints::hash(key);
        usize::try_from(hash >> SHARD_SHIFT).unwrap_or_default() % SHARDS
    }

    fn shard(&self, index: usize) -> Result<&Shard> {
        self.shards.get(index).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a page table shard is missing"))
    }

    /// The map of `key`'s shard, locked exclusively.
    fn map(&self, key: Key) -> Result<Map<'_>> {
        Ok(write_map(&self.shard(Self::shard_of(key))?.frames))
    }

    /// The map of `key`'s shard, locked shared. That is enough to pin a
    /// frame, as a frame is claimed for another page only under the
    /// exclusive lock.
    fn shared_map(&self, key: Key) -> Result<RwLockReadGuard<'_, Xxh3Map<Key, usize>>> {
        self.shard(Self::shard_of(key))?.frames.read().map_err(crate::sync::poisoned)
    }

    /// The maps of the shards of `a` and `b`, locked in shard order. The
    /// second is `None` when they share a shard.
    fn maps(&self, a: Key, b: Key) -> Result<(Map<'_>, Option<Map<'_>>)> {
        let (sa, sb) = (Self::shard_of(a), Self::shard_of(b));
        let (first, second) = (self.shard(sa)?, self.shard(sb)?);
        if sa == sb {
            return Ok((write_map(&first.frames), None));
        }
        if sa < sb {
            let ga = write_map(&first.frames);
            return Ok((ga, Some(write_map(&second.frames))));
        }
        let gb = write_map(&second.frames);
        Ok((write_map(&first.frames), Some(gb)))
    }
}

impl BufferPool {
    /// Holds page or block `id` of `file` for reading.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not registered, or the page is not
    /// allocated; -918 if every frame is held, refused at once, never
    /// waited for (RULES.md D38); the errors of reading the page or block,
    /// or of writing back the page whose frame it takes.
    pub fn read(&self, file: FileId, id: u64) -> Result<PageRef<'_>> {
        self.read_noting(Key { file, id }).map(|(page, _)| page)
    }

    /// Holds `key` for reading, as `read` does, and says whether the pool
    /// missed it and evicted another page for it (`hold`, `tally.rs`).
    pub(super) fn read_noting(&self, key: Key) -> Result<(PageRef<'_>, bool)> {
        self.read_noting_at(key, super::hits::Hints::hash(key))
    }

    /// As `read_noting`, of the page whose hash is `hash` (`page_hash`).
    pub(super) fn read_noting_at(&self, key: Key, hash: u64) -> Result<(PageRef<'_>, bool)> {
        if let Some(page) = self.read_hinted_at(key, hash) {
            return Ok((page, false));
        }
        let (frame, missed) = self.hold(key, Fill::Read)?;
        let pin = Pin(frame);
        Ok((PageRef { content: frame.content.read().map_err(crate::sync::poisoned)?, frame, _pin: Some(pin) }, missed))
    }

    /// Holds page `id` of pager file `file` for writing. It is dirty from
    /// now on.
    ///
    /// # Errors
    ///
    /// As `read`; SQLCODE -910 also if `file` is a block file.
    pub fn write(&self, file: FileId, id: PageId) -> Result<PageMut<'_>> {
        self.pager(file)?;
        let (frame, _) = self.hold(Key { file, id: id.0 }, Fill::Read)?;
        Ok(self.held_for_writing(frame))
    }

    /// Allocates a page of pager file `file` and holds it for writing, with
    /// no content.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file; SQLCODE -918
    /// if every frame is held, or its file is kept in memory of a budget
    /// with no room for the page (`Pager::reserve`); the errors of writing
    /// back the page whose frame it takes.
    pub fn new_page(&self, file: FileId) -> Result<(PageId, PageMut<'_>)> {
        let pager = self.pager(file)?;
        let id = passing::one_page(pager)?;
        match pager.reserve(id).and_then(|()| self.hold(Key { file, id: id.0 }, Fill::Empty)) {
            Ok((frame, _)) => Ok((id, self.held_for_writing(frame))),
            Err(e) => {
                // Never written, so nothing refers to it.
                let _ = pager.free(&[Extent { start: id, count: 1 }]);
                Err(e)
            }
        }
    }

    /// Frees page `id` of pager file `file`, in the pool and in its file,
    /// once no one holds its frame. A latch or a pin on the frame is waited
    /// out a bounded while, as another thread may hold either for a moment
    /// whatever page the frame holds (RULES.md D2831). Readers that lock
    /// nothing may be reading the page meanwhile, each for as long as one
    /// read takes, and find it no longer theirs when they look again
    /// (`engine/hash.rs`). Either hold is waited for a bounded while only
    /// (`claim.rs`), as it may be the calling thread's own, which no pool
    /// tracks. A pin is waited for longer than a latch, as a reader holding
    /// a pin may wait for a frame for another page meanwhile.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file, or the page
    /// stays pinned or latched for longer than any one read takes (the hold
    /// may be the caller's own); the pager's errors of freeing it.
    pub fn free(&self, file: FileId, id: PageId) -> Result<()> {
        let pager = self.pager(file)?;
        let key = Key { file, id: id.0 };
        let held = || SqlError::new(Code::Api, format!("[DESIGN] page {} of file {} is held, so it cannot be freed", id.0, file.0));
        let mut round = 0_u32;
        loop {
            let mut map = self.map(key)?;
            let Some(&index) = map.get(&key) else { break };
            let frame = self.frame(index)?;
            // The page is being written back from a frame that now holds
            // another page, so wait.
            if frame.key() != Some(key) {
                drop(map);
                frame.settled();
                continue;
            }
            // Held if pinned, or latched. Either may be another thread's for a
            // moment. A read whose stale hint names the frame latches it, and
            // an eviction weighing it latches it (`hits.rs`, `claim.rs`). A
            // read of a page still mapped to the frame while it is filled for
            // this one pins it until it sees the page is not its own
            // (`settled_holding`). The pins are looked at again under the
            // latch (`Frame::taken`).
            let taken = if frame.pins.load(Ordering::Acquire) > 0 { Err(Kept::Pinned) } else { frame.taken() };
            let mut content = match taken {
                Ok(content) => content,
                Err(kept) => {
                    drop(map);
                    let rounds = match kept {
                        Kept::Pinned => claim::FREE_PIN_ROUNDS,
                        Kept::Latched => claim::FREE_ROUNDS,
                    };
                    if claim::latch_wait(&mut round, rounds) {
                        self.counters.held_waits.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    return Err(held());
                }
            };
            if frame.owed.load(Ordering::Acquire) {
                self.owed_copy(frame, &content);
            }
            map.remove(&key);
            frame.set_key(None);
            frame.dirty.store(false, Ordering::Release);
            content.clear();
            lock_builtin(&self.empty).push(index);
            break;
        }
        pager.free(&[Extent { start: id, count: 1 }])
    }

    /// \[DESIGN\] (RULES.md D3854) Gives up the frame of page `id` of block
    /// file `file`, if one holds it clean and no one holds the frame, as
    /// the page will not be read again. It waits for no one, and a frame
    /// held is left to the evictor. So a group merged away leaves no
    /// frames, and the pages read after it reuse those it held.
    pub fn forget(&self, file: FileId, id: u64) {
        let key = Key { file, id };
        let Ok(mut map) = self.map(key) else { return };
        let Some(index) = map.get(&key).copied() else { return };
        let Ok(frame) = self.frame(index) else { return };
        // Looked at under the latch, as a page is made dirty under it.
        let Ok(mut content) = frame.taken() else { return };
        if frame.key() != Some(key) || frame.dirty.load(Ordering::Acquire) || frame.owed.load(Ordering::Acquire) {
            return;
        }
        map.remove(&key);
        frame.set_key(None);
        content.clear();
        lock_builtin(&self.empty).push(index);
    }

    fn frame(&self, index: usize) -> Result<&Frame> {
        self.frames
            .get(index)
            .ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] the eviction policy proposed frame {index}, past the pool's frames")))
    }
}

impl BufferPool {
    /// Pins the frame holding `key`, filling one if none does, and makes it
    /// the hint of `key`. It says whether it filled a frame that held
    /// another page, evicted for it. That is a miss of a pool with no frame
    /// empty, which a structure's tally counts. A first read into an empty
    /// frame is not counted (RULES.md D1230).
    pub(super) fn hold(&self, key: Key, fill: Fill) -> Result<(&Frame, bool)> {
        // Found by its hint, it is pinned with no shard locked (`hits.rs`).
        if let Some(frame) = self.pin_hinted(key) {
            return Ok((frame, false));
        }
        loop {
            if let Some(pinned) = self.pin_mapped(key)? {
                if let Some(frame) = self.settled_holding(pinned, key)? {
                    self.hints.note(key, pinned.0);
                    return Ok((frame, false));
                }
                // Its load failed, or it was put back, so try again.
                continue;
            }
            if let Some(claim) = self.claim(key)? {
                let frame = self.fill(key, claim, fill)?;
                self.hints.note(key, claim.frame);
                return Ok((frame, claim.evicted));
            }
        }
    }

    /// Pins the frame mapped to `key`, if one is. It gives the frame's index
    /// and whether it was loading when pinned, seen under the shard's lock.
    /// A frame starts loading, and a page mapped to a loading frame is
    /// unmapped, only under the shard's exclusive lock.
    pub(super) fn pin_mapped(&self, key: Key) -> Result<Option<(usize, bool)>> {
        let map = self.shared_map(key)?;
        let Some(&index) = map.get(&key) else { return Ok(None) };
        let frame = self.frame(index)?;
        frame.pins.fetch_add(1, Ordering::AcqRel);
        Ok(Some((index, frame.loading.load(Ordering::Acquire))))
    }

    /// The frame pinned as `pin_mapped` gave it, once it is not loading, if
    /// it holds `key`. Otherwise it is unpinned. A frame that was not
    /// loading when pinned holds `key` and cannot change page while pinned.
    /// One that was loading is checked, whether or not it is loading still.
    /// It may have been filled for another page while `key` was written
    /// back, or emptied.
    pub(super) fn settled_holding(&self, (index, loading): (usize, bool), key: Key) -> Result<Option<&Frame>> {
        let frame = self.frame(index)?;
        // Not loading when pinned, it cannot start to while pinned.
        let waited = loading && frame.settled();
        if loading && frame.key() != Some(key) {
            drop(Pin(frame));
            return Ok(None);
        }
        self.hints.hit();
        // The shard is found, its page hashed, only for a wait to count.
        if waited {
            count(&self.shard(Self::shard_of(key))?.waits);
        }
        self.eviction.accessed(index);
        Ok(Some(frame))
    }

    /// Writes back what `claim`'s frame held if it must, then fills it for
    /// `key`. If either fails, the frame is put back as it was (or emptied)
    /// and the error returned.
    fn fill(&self, key: Key, claim: Claim, fill: Fill) -> Result<&Frame> {
        let frame = self.frame(claim.frame)?;
        // [DESIGN] RULES.md D474. The buffer of the page it held is reused.
        let mut content = self.emptied(key, claim)?;
        match fill {
            Fill::Read => {
                super::missed(&self.counters.misses);
                if let Err(e) = self.read_into(key, &mut content) {
                    self.restore_empty(claim.frame, key);
                    return Err(e);
                }
            }
            Fill::Empty => content.clear(),
        }
        *frame.latched() = content;
        match fill {
            Fill::Empty => self.made_dirty(frame),
            Fill::Read => frame.dirty.store(false, Ordering::Release),
        }
        frame.ready();
        self.eviction.accessed(claim.frame);
        Ok(frame)
    }

    /// Empties `claim`'s frame, claimed for `key`, and writes back what it
    /// held if it must. It returns the buffer that held the old page for
    /// the page read into the frame, unless it grew past `REUSED_BYTES`
    /// (RULES.md D474). Its bytes are left, as the read overwrites them,
    /// and only what it lacks of a page is zeroed (RULES.md D3841). If
    /// writing back fails, the frame is put back as it was and the error
    /// returned.
    fn emptied(&self, key: Key, claim: Claim) -> Result<Vec<u8>> {
        let frame = self.frame(claim.frame)?;
        let old_content = mem::take(&mut *frame.latched());
        if let Some(old) = claim.write_back {
            let written = if claim.owed { self.owed_now(old, &old_content) } else { self.write_back(old, &old_content) };
            if let Err(e) = written {
                self.restore(claim.frame, key, old, old_content);
                return Err(e);
            }
            // Written back, so a thread wanting it now reads it from the
            // file.
            if let Ok(mut map) = self.map(old)
                && map.get(&old) == Some(&claim.frame)
            {
                map.remove(&old);
            }
        }
        Ok(if old_content.capacity() > REUSED_BYTES { Vec::new() } else { old_content })
    }

    /// Reads `key` from its file into `content`.
    fn read_into(&self, key: Key, content: &mut Vec<u8>) -> Result<()> {
        match self.source(key.file)? {
            Source::Pages(pager) => pager.read(PageId(key.id), content),
            Source::Blocks(blocks) => blocks.read_into(BlockId(key.id), content).map(|_| ()),
            Source::Held(held) => match held.upgrade() {
                Some(blocks) => blocks.read_into(BlockId(key.id), content).map(|_| ()),
                None => Err(SqlError::new(Code::Api, format!("[DESIGN] the block file {} is closed", key.file.0))),
            },
        }
    }

    /// Writes `content` back as page `key`.
    fn write_back(&self, key: Key, content: &[u8]) -> Result<()> {
        self.pager(key.file)?.write(PageId(key.id), content)?;
        count(&self.counters.write_backs);
        Ok(())
    }
}

// Unit tests of a page freed while another thread latches its frame, and
// of one refused while pinned (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
