//! \[DESIGN\] Reads that hit (RULES.md D30). They write only one shared
//! thing, the latch of the frame read. A table of hints, atomic words read
//! without a lock, says where each page's frame was last found. The frame
//! is latched shared without waiting, and checked to hold the page and not
//! be filling. The latch keeps the frame from eviction, which takes it
//! exclusively (`pool.rs`), so no pin is taken. An eviction takes a frame
//! so latched as busy for a moment, and waits for it a bounded while
//! (`pool/claim.rs`). A hit is counted on a stripe of the counters by
//! thread, each stripe on its own cache line.
//!
//! A hint is only a guess, written as the locked way finds or fills a page.
//! A stale hint, or a frame latched exclusively, sends the read the locked
//! way.
//!
//! A page held to be written or owned is pinned the same way (RULES.md
//! D854). Its frame is found by its hint and latched shared without
//! waiting. The pin is taken under that latch once the frame is seen to
//! hold the page, and the latch is let go. No shard is locked and no map
//! searched. What takes a frame from its page latches it exclusively first
//! and then looks at its pins (`Frame::taken`). So it sees a pin taken
//! under the latch, and none is taken while it holds the latch.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{RwLockWriteGuard, TryLockError};

use super::{BufferPool, FileId, Frame, Key, PageRef, Pin, count};
use crate::error::Result;
use crate::sync::thread_stripe;

/// \[DESIGN\] Stripes of the hit counters. There are more than the threads
/// that read at once, so they seldom share one.
const STRIPES: usize = 64;

/// A counter alone on its cache lines.
#[repr(align(128))]
#[derive(Default)]
struct Stripe(AtomicU64);

/// \[DESIGN\] The tables of hints a pool may grow to after its first,
/// each twice the slots of the last (RULES.md D2521). As many double a
/// table past any memory.
const TABLES: usize = 48;

/// A table of hints.
struct Table {
    /// For each hash, the frame last found for a page of it, plus one, or 0
    /// for none.
    slots: Box<[AtomicU64]>,
    /// The bits of a hash dropped, so the slots number 2 to the power of 64
    /// less this.
    shift: u32,
}

impl Table {
    /// A table for a pool of `frames` frames, of twice as many slots
    /// rounded up to a power of two.
    fn new(frames: usize) -> Table {
        let slots = frames.saturating_mul(2).max(2).next_power_of_two();
        let shift = 64_u32.saturating_sub(slots.trailing_zeros());
        Table { slots: (0..slots).map(|_| AtomicU64::new(0)).collect(), shift }
    }
}

/// The hints of a pool, and its hit counters by stripe. A pool grown past
/// half its table's slots (`pool/resize.rs`) has a table made for its
/// frames, empty, read from then on. The tables before are kept unread, as
/// a reader may hold one still, and a hint is only a guess (RULES.md D2521).
pub(super) struct Hints {
    first: Table,
    more: [OnceLock<Table>; TABLES],
    /// The table read, 0 for the first and `n` for `more`'s `n - 1`.
    current: AtomicUsize,
    stripes: Box<[Stripe]>,
}

impl Hints {
    /// Hints for a pool of `frames` frames.
    pub(super) fn new(frames: usize) -> Hints {
        Hints {
            first: Table::new(frames),
            more: std::array::from_fn(|_| OnceLock::new()),
            current: AtomicUsize::new(0),
            stripes: (0..STRIPES).map(|_| Stripe::default()).collect(),
        }
    }

    /// The table read now.
    #[inline]
    fn table(&self) -> &Table {
        match self.current.load(Ordering::Acquire).checked_sub(1) {
            None => &self.first,
            Some(n) => self.grown(n),
        }
    }

    /// Table `n` of `more`, the one read once a pool has grown. It is kept
    /// out of line so `table`, read on every hit, stays small.
    #[inline(never)]
    fn grown(&self, n: usize) -> &Table {
        self.more.get(n).and_then(OnceLock::get).unwrap_or(&self.first)
    }

    /// Makes a table for a pool of `frames` frames, if they are past half
    /// the slots of the table read now. A pool's growths take turns
    /// (`pool/resize.rs`), so one makes it.
    pub(super) fn grow(&self, frames: usize) {
        if frames.saturating_mul(2) <= self.table().slots.len() {
            return;
        }
        let next = self.current.load(Ordering::Acquire);
        let Some(slot) = self.more.get(next) else { return };
        if slot.set(Table::new(frames)).is_ok() {
            self.current.store(next.saturating_add(1), Ordering::Release);
        }
    }

    /// The hash a page is placed by, XXH3-64 of its file and number
    /// (RULES.md D460). Its shard is picked by the same hash.
    #[inline]
    pub(super) fn hash(key: Key) -> u64 {
        crate::hash::xxhash::Words::new(0).pair(u64::from(key.file.0), key.id)
    }

    /// The slot of the page whose hash is `hash`, by its top bits.
    #[inline]
    fn slot_at(&self, hash: u64) -> Option<&AtomicU64> {
        let table = self.table();
        table.slots.get(usize::try_from(hash.checked_shr(table.shift).unwrap_or_default()).unwrap_or_default())
    }

    /// The slot of `key`.
    #[inline]
    fn slot(&self, key: Key) -> Option<&AtomicU64> {
        self.slot_at(Hints::hash(key))
    }

    /// Notes `key` found in frame `index`. The slot is written only when
    /// it says otherwise. A page held again and again, as every write holds
    /// its page, is found where it was. A store of the same frame would
    /// still take the slot's cache line from the threads reading the hints
    /// beside it.
    pub(super) fn note(&self, key: Key, index: usize) {
        let noted = u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1);
        if let Some(slot) = self.slot(key).filter(|slot| slot.load(Ordering::Relaxed) != noted) {
            slot.store(noted, Ordering::Relaxed);
        }
    }

    /// The frame the page whose hash is `hash` was last found in, if any.
    #[inline]
    pub(super) fn frame_at(&self, hash: u64) -> Option<usize> {
        let hinted = self.slot_at(hash)?.load(Ordering::Relaxed);
        usize::try_from(hinted.checked_sub(1)?).ok()
    }

    /// The frame `key` was last found in, if any.
    #[inline]
    pub(super) fn frame_of(&self, key: Key) -> Option<usize> {
        self.frame_at(Hints::hash(key))
    }

    /// Counts a hit, on the thread's stripe, and on the thread's own meter
    /// for its statement (RULES.md D2541).
    #[inline]
    pub(super) fn hit(&self) {
        crate::threads::meter::hit();
        if let Some(stripe) = self.stripes.get(thread_stripe(STRIPES)) {
            count(&stripe.0);
        }
    }

    /// The hits counted.
    pub(super) fn hits(&self) -> u64 {
        self.stripes.iter().fold(0_u64, |n, s| n.saturating_add(s.0.load(Ordering::Relaxed)))
    }
}

/// Why a frame was not taken from its page.
pub(super) enum Kept {
    /// Its latch is held, for as long as one read of its page takes, or
    /// one look at the frame by a thread that wants another (RULES.md D2831).
    Latched,
    /// It is pinned, for as long as its holder likes.
    Pinned,
}

impl Frame {
    /// Its content latched exclusively and its version moved on, to take
    /// the frame from the page it holds. That happens only if no one holds
    /// its latch and, seen under the latch, no one pins it. A pin taken
    /// through a hint is taken under the latch held shared
    /// (`BufferPool::pin_hinted`). So it is seen here, and none is taken
    /// while this latch is held.
    pub(super) fn taken(&self) -> std::result::Result<RwLockWriteGuard<'_, Vec<u8>>, Kept> {
        let latch = self.try_latched().ok_or(Kept::Latched)?;
        if self.pins.load(Ordering::Acquire) > 0 {
            return Err(Kept::Pinned);
        }
        Ok(latch)
    }
}

impl BufferPool {
    /// \[DESIGN\] (RULES.md D1329) Whether `key`'s hint names a frame
    /// that holds the page now. It is read with no latch and no lock,
    /// nothing is counted, and the eviction policy is told nothing. It is
    /// a guess, as the frame may be taken for another page the moment
    /// after, or its key read while it is being set. That is enough for
    /// read-ahead, which is advice, and for nothing that reads the page.
    pub(super) fn hinted(&self, key: Key) -> bool {
        self.hints.frame_of(key).and_then(|index| self.frames.get(index)).is_some_and(|frame| frame.key() == Some(key))
    }

    /// The frame holding page `key`, pinned, if its hint finds it at once,
    /// holding the page and not filling. The pin is taken under its latch
    /// held shared, which is then let go (RULES.md D854). The eviction
    /// policy is told once the latch is let go, with no lock held (R-ERR-4).
    pub(super) fn pin_hinted(&self, key: Key) -> Option<&Frame> {
        let index = self.hints.frame_of(key)?;
        let frame = self.frames.get(index)?;
        {
            let _latch = match frame.content.try_read() {
                Ok(latch) => latch,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => return None,
            };
            if frame.loading.load(Ordering::Acquire) || frame.key() != Some(key) {
                return None;
            }
            frame.pins.fetch_add(1, Ordering::AcqRel);
        }
        self.hints.hit();
        self.eviction.accessed(index);
        Some(frame)
    }

    /// Page or block `key`, whose hash is `hash` (`page_hash`), held for
    /// reading if its hint finds it at once. Its frame is latched shared,
    /// holds it, and is not filling. The eviction policy is told of the use
    /// of the frame hinted before the latch is taken, with no lock held
    /// (RULES.md R-ERR-4). For a stale hint it is told of a frame not used,
    /// which its contract allows. The hash is given by a caller that places
    /// the page by it too, so it is made once a read (RULES.md D951).
    #[inline]
    pub(super) fn read_hinted_at(&self, key: Key, hash: u64) -> Option<PageRef<'_>> {
        self.read_in_frame(key, self.hints.frame_at(hash)?)
    }

    /// Page or block `key` held for reading if frame `index` holds it now,
    /// as `read_hinted_at` holds it of its hint's frame. The frame is
    /// latched shared without waiting, holds it, and is not filling, and no
    /// pin is taken.
    #[inline]
    pub(super) fn read_in_frame(&self, key: Key, index: usize) -> Option<PageRef<'_>> {
        let frame = self.frames.get(index)?;
        self.eviction.accessed(index);
        let content = match frame.content.try_read() {
            Ok(content) => content,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        if frame.loading.load(Ordering::Acquire) || frame.key() != Some(key) {
            return None;
        }
        self.hints.hit();
        Some(PageRef { content, frame, _pin: None })
    }

    /// \[DESIGN\] The hash the pool places page `id` of `file` by, for a
    /// caller that keeps its own note of the page in a place of the same
    /// hash and reads it through `read_resident_at` or `read_stamped_at`,
    /// so the page is hashed once a read (RULES.md D951).
    #[inline]
    #[must_use]
    pub fn page_hash(file: FileId, id: u64) -> u64 {
        Hints::hash(Key { file, id })
    }

    /// \[DESIGN\] Page `id` of pager file `file`, held for reading if a frame
    /// holds it now. It is none if no frame does, and nothing is read from
    /// the file. It is for a page whose number is only a guess, which may be
    /// free (RULES.md D500, `engine/tree/near.rs`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the pool's maps are missing a shard, which `new`
    /// prevents.
    pub fn read_resident(&self, file: FileId, id: u64) -> Result<Option<PageRef<'_>>> {
        self.read_resident_at(file, id, BufferPool::page_hash(file, id))
    }

    /// \[DESIGN\] As `read_resident`, of the page whose hash is `hash`
    /// (`page_hash`).
    ///
    /// # Errors
    ///
    /// As `read_resident`.
    pub fn read_resident_at(&self, file: FileId, id: u64, hash: u64) -> Result<Option<PageRef<'_>>> {
        let key = Key { file, id };
        if let Some(page) = self.read_hinted_at(key, hash) {
            return Ok(Some(page));
        }
        let Some(pinned) = self.pin_mapped(key)? else { return Ok(None) };
        let Some(frame) = self.settled_holding(pinned, key)? else { return Ok(None) };
        self.hints.note(key, pinned.0);
        let pin = Pin(frame);
        Ok(Some(PageRef { content: frame.content.read().map_err(crate::sync::poisoned)?, frame, _pin: Some(pin) }))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::disk::buffer::{Clock, FileId};
    use crate::disk::encoding::Pipeline;
    use crate::disk::memory::MemoryFileSystem;
    use crate::disk::pager::Pager;
    use crate::error::Code;
    use crate::hash::HashFunction;
    use crate::hash::crc::{CRC32_ISCSI, Crc};

    /// Verifies: [DESIGN] RULES.md D854. A page held is pinned through its
    /// hint, and its frame then cannot be taken from it, as it is seen
    /// pinned under its latch. So a pool of one frame refuses another page
    /// (SQLCODE -918) until the pin is let go. A stale hint, whose frame
    /// holds another page, pins nothing. A frame latched is not taken.
    #[test]
    fn a_page_pinned_through_its_hint_keeps_its_frame() {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/h"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(1, Box::new(Clock::new(1))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let a = pool.new_page(file).map(|(id, _)| id).unwrap();
        let key = Key { file, id: a.0 };
        let frame = pool.pin_hinted(key).unwrap();
        assert_eq!(frame.pins.load(Ordering::Acquire), 1, "pinned, and nothing else holds it");
        assert!(matches!(frame.taken(), Err(Kept::Pinned)), "seen pinned under its latch");
        assert_eq!(pool.new_page(file).err().map(|e| e.code), Some(Code::Resources), "its frame kept");
        let held = frame.content.read().unwrap();
        assert!(matches!(frame.taken(), Err(Kept::Latched)));
        drop(held);
        drop(Pin(frame));
        assert!(frame.taken().is_ok(), "let go");
        let b = pool.new_page(file).map(|(id, _)| id).unwrap();
        assert_eq!(pool.hints.frame_of(key), Some(0), "the hint of the page evicted still names the frame");
        assert!(pool.pin_hinted(key).is_none(), "which holds another page now");
        let again = pool.pin_hinted(Key { file, id: b.0 }).unwrap();
        assert_eq!(again.index, 0);
        drop(Pin(again));
    }

    /// Verifies: [DESIGN] RULES.md D854. Writers that own pages, pinned
    /// through their hints, keep their frames while readers of other
    /// pages evict through a pool far smaller than the file, and while
    /// pages are made and freed beside them. Each page names itself and
    /// counts its writes; a frame taken from an owner would show another
    /// page's name under the owner's hands, or lose a count.
    #[test]
    fn owners_pinned_through_hints_keep_their_frames_under_evictions_and_frees() {
        const PAGES: u64 = 48;
        const ROUNDS: u64 = 400;
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/c"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(12, Box::new(Clock::new(12))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let ids: Vec<_> = (0..PAGES).map(|_| pool.new_page(file).map(|(id, _)| id).unwrap()).collect();
        for id in &ids {
            *pool.write(file, *id).unwrap() = [id.0.to_le_bytes(), 0_u64.to_le_bytes()].concat();
        }
        let word = |page: &[u8], at: usize| u64::from_le_bytes(page[at..at + 8].try_into().unwrap());
        let writer = |n: u64| {
            for round in 0..ROUNDS {
                let id = ids[usize::try_from((n * 7 + round * 5) % PAGES).unwrap()];
                let owned = pool.own(file, id).unwrap();
                let before = word(&owned.read(), 8);
                std::thread::yield_now();
                let mut page = pool.write_owned(&owned).unwrap();
                assert_eq!((word(&page, 0), word(&page, 8)), (id.0, before), "the frame owned holds its page as read");
                page[8..16].copy_from_slice(&(before + 1).to_le_bytes());
            }
        };
        let reader = |n: u64| {
            for round in 0..ROUNDS * 4 {
                let id = ids[usize::try_from((n + round * 11) % PAGES).unwrap()];
                assert_eq!(word(&pool.read(file, id.0).unwrap(), 0), id.0);
            }
        };
        let churn = || {
            for _ in 0..ROUNDS {
                let made = pool.new_page(file).map(|(id, _)| id);
                // Refused while every frame is held, which costs a round.
                if let Ok(id) = made {
                    pool.free(file, id).unwrap();
                }
            }
        };
        std::thread::scope(|threads| {
            (0..4).for_each(|n| drop(threads.spawn(move || writer(n))));
            (0..3).for_each(|n| drop(threads.spawn(move || reader(n))));
            threads.spawn(churn);
        });
        let written: u64 = ids.iter().map(|id| word(&pool.read(file, id.0).unwrap(), 8)).sum();
        assert_eq!(written, 4 * ROUNDS, "no write lost");
    }

    /// Verifies: [DESIGN] RULES.md D30. A hint gives the frame last noted
    /// for its page, and none before. Hits counted on stripes add up.
    #[test]
    fn hints_give_the_frame_last_noted() {
        let hints = Hints::new(10);
        let key = Key { file: FileId(1), id: 7 };
        assert_eq!(hints.frame_of(key), None);
        hints.note(key, 3);
        assert_eq!(hints.frame_of(key), Some(3));
        hints.note(key, 0);
        assert_eq!(hints.frame_of(key), Some(0));
        hints.hit();
        hints.hit();
        assert_eq!(hints.hits(), 2);
        assert_eq!(hints.table().slots.len(), 32);
    }
}
