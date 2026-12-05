//! \[DESIGN\] Copies of pages at a version, kept once for every thread
//! that keeps one (RULES.md D3706). A thread that keeps a copy of a node
//! (`engine/tree/inner.rs`, `engine/tree/leaves.rs`) asks the pool for
//! it. Two threads that copy a page at the same stamp copy the same
//! bytes, as the frame's version moves on before any byte changes
//! (`versions.rs`, D502). So the first copy made is handed to every thread
//! after it, and a hot node costs its bytes once, not once a thread.
//!
//! The copies sit in sets by the page's hash, each of a few ways, each
//! set under a lock of its own. A thread takes one only as it keeps a new
//! copy, never as it reads one, so no read of a copy writes a word another
//! thread reads. A copy given way here lives on in the threads that hold
//! it, until each lets it go.
//!
//! A pool keeps at most a sixteenth as many copies as it has frames, and
//! no more than its sets hold. A pool made in a memory budget charges the
//! bytes of each copy it keeps to a reservation of its own, so what the
//! copies take is counted as the frames are (RULES.md D38).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::versions::Stamp;
use super::{BufferPool, Key, PageRef};
use crate::memory::Reservation;
use crate::sync::lock_builtin;

/// \[DESIGN\] The sets of copies a pool keeps. A power of two, as a set is
/// the top bits of the page's hash. With `WAYS`, 1,024 copies, four times
/// the copies one thread keeps (RULES.md D807), so the hot nodes of
/// threads whose mixes differ still meet here. At the default 8 KiB page
/// that is 8 MiB a pool.
const SETS: usize = 256;
/// The bits of a hash that are not a set.
const SHIFT: u32 = u64::BITS - SETS.trailing_zeros();
/// \[DESIGN\] The copies in a set. Four ways keep two hot pages whose
/// hashes meet from taking each other's place, at a short look in a set.
const WAYS: usize = 4;
/// \[DESIGN\] The frames of a pool for each copy it may keep. So the
/// copies of a small pool take at most a sixteenth beside its frames, and
/// a large pool's are bounded by its sets alone.
const FRAMES_A_COPY: usize = 16;

/// A copy of a page, the stamp it was read with, and its bytes.
struct Copy {
    key: Key,
    stamp: Stamp,
    bytes: Arc<[u8]>,
}

/// One set of copies, and the way to give up next when none is stale.
#[derive(Default)]
struct Set {
    ways: Vec<Copy>,
    hand: usize,
}

/// \[DESIGN\] The copies of a pool, made as a first thread keeps one.
pub(super) struct Copies {
    sets: OnceLock<Box<[Mutex<Set>]>>,
    /// The most it keeps, by the frames the pool was made with.
    most: usize,
    /// The copies it keeps now.
    kept: AtomicUsize,
    /// What they are charged to, for a pool made in a memory budget.
    charge: Mutex<Option<Reservation>>,
}

impl Copies {
    /// The copies of a pool of `frames` frames, charged to nothing yet.
    pub(super) fn of(frames: usize) -> Copies {
        let most = frames.checked_div(FRAMES_A_COPY).unwrap_or_default().min(SETS.saturating_mul(WAYS));
        Copies { sets: OnceLock::new(), most, kept: AtomicUsize::new(0), charge: Mutex::new(None) }
    }

    /// Charges the copies from now on to `reservation`, which holds the
    /// bytes of those kept already.
    pub(super) fn charge_to(&self, mut reservation: Reservation, page: usize) {
        reservation.resize_anyway(self.kept.load(Ordering::Acquire).saturating_mul(page));
        *lock_builtin(&self.charge) = Some(reservation);
    }

    /// The most bytes the copies take, for a reservation planned at that
    /// (`Reservation::stand_up_to`), with pages of `page` bytes.
    pub(super) fn most_bytes(&self, page: usize) -> usize {
        self.most.saturating_mul(page)
    }

    /// Makes its reservation, if it has one, standing while the database
    /// is open, planned at the most its copies take (RULES.md D683).
    pub(super) fn stand(&self, page: usize) {
        if let Some(held) = lock_builtin(&self.charge).as_mut() {
            held.stand_up_to(self.most_bytes(page));
        }
    }

    /// Whether one more copy of `bytes` bytes may be kept. If so it is
    /// counted, and charged to the reservation if there is one.
    fn admit(&self, bytes: usize) -> bool {
        let next = |n: usize| (n < self.most).then(|| n.saturating_add(1));
        let mut seen = self.kept.load(Ordering::Acquire);
        loop {
            let Some(more) = next(seen) else { return false };
            match self.kept.compare_exchange_weak(seen, more, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(now) => seen = now,
            }
        }
        if let Some(held) = lock_builtin(&self.charge).as_mut() {
            let now = held.bytes().saturating_add(bytes);
            held.resize_anyway(now);
        }
        true
    }

    fn set(&self, hash: u64) -> Option<&Mutex<Set>> {
        let sets = self.sets.get_or_init(|| (0..SETS).map(|_| Mutex::default()).collect());
        sets.get(usize::try_from(hash.checked_shr(SHIFT).unwrap_or_default()).ok()?)
    }
}

impl Set {
    /// The way a new copy of the page `key` names takes. A copy of the same
    /// page, or one no longer current by `current`, gives way first. Else a
    /// way not yet used, else the one the hand points at. It is none for a
    /// way not yet used.
    fn place(&mut self, key: Key, current: impl Fn(&Copy) -> bool) -> Option<usize> {
        if let Some(at) = self.ways.iter().position(|old| old.key == key || !current(old)) {
            return Some(at);
        }
        if self.ways.len() < WAYS {
            return None;
        }
        let hand = self.hand;
        self.hand = hand.checked_add(1).and_then(|n| n.checked_rem(WAYS)).unwrap_or(0);
        Some(hand)
    }
}

impl BufferPool {
    /// \[DESIGN\] A copy of `page`, held for reading in this pool, and the
    /// stamp it was read with (RULES.md D3706). It is the copy kept
    /// already of the page at that stamp, if the pool has one, else one
    /// made now and kept in the place `Set::place` gives.
    pub fn shared_copy(&self, page: &PageRef<'_>) -> (Arc<[u8]>, Stamp) {
        let stamp = self.stamp_of(page);
        let Some(key) = page.frame.key() else { return (Arc::from(&page[..]), stamp) };
        let Some(set) = self.copies.set(BufferPool::page_hash(key.file, key.id)) else { return (Arc::from(&page[..]), stamp) };
        let mut set = lock_builtin(set);
        if let Some(copy) = set.ways.iter().find(|copy| copy.key == key && copy.stamp == stamp) {
            return (Arc::clone(&copy.bytes), stamp);
        }
        let bytes: Arc<[u8]> = Arc::from(&page[..]);
        let copy = Copy { key, stamp, bytes: Arc::clone(&bytes) };
        let placed = set.place(key, |old| self.unchanged(old.key.file, old.key.id, old.stamp));
        let at = if let Some(at) = placed {
            at
        } else {
            if self.copies.admit(bytes.len()) {
                set.ways.push(copy);
                return (bytes, stamp);
            }
            // At the pool's most, a set not full gives up its hand's way,
            // and an empty one keeps nothing.
            set.hand.checked_rem(set.ways.len()).unwrap_or(0)
        };
        if let Some(way) = set.ways.get_mut(at) {
            *way = copy;
        }
        (bytes, stamp)
    }

    /// The copies the pool keeps now, for tests.
    #[cfg(test)]
    pub(crate) fn shared_copies(&self) -> usize {
        self.copies.sets.get().map_or(0, |sets| sets.iter().map(|set| lock_builtin(set).ways.len()).sum())
    }
}

// Unit tests of the copies a pool keeps once for its threads (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests {
    use super::super::versions::tests::{pager, pool};
    use super::*;
    use crate::disk::buffer::FileId;
    use crate::disk::pager::PageId;
    use crate::memory::MemoryBudget;

    /// A copy of page `id` of the pool's file, as a thread keeps one.
    fn copy(pool: &BufferPool, file: FileId, id: u64) -> (Arc<[u8]>, Stamp) {
        pool.shared_copy(&pool.read(file, id).unwrap())
    }

    /// Verifies: [DESIGN] RULES.md D3706. Two copies of a page at one stamp
    /// are one buffer, its content the page's. A write of the page moves
    /// its stamp on, and the copy then made is another buffer, of the
    /// bytes written, which takes the old copy's way rather than another.
    #[test]
    fn copies_at_one_stamp_are_one_buffer() {
        let (pool, file) = pool(64);
        let id = pool.new_page(file).unwrap().0;
        let (first, stamp) = copy(&pool, file, id.0);
        let (again, same) = copy(&pool, file, id.0);
        assert!(Arc::ptr_eq(&first, &again) && stamp == same, "one buffer");
        assert_eq!(&first[..], &pool.read(file, id.0).unwrap()[..]);
        *pool.write(file, id).unwrap() = vec![9; 16];
        let (written, moved) = copy(&pool, file, id.0);
        assert!(!Arc::ptr_eq(&first, &written) && moved != stamp, "a new stamp, a new buffer");
        assert_eq!(written.first(), Some(&9));
        assert_eq!(pool.shared_copies(), 1, "in the old copy's way");
    }

    /// Verifies: [DESIGN] RULES.md D3706. In a set whose ways are full, a
    /// copy no longer current gives way before a current one; with all
    /// current, the hand's way gives way. However many pages are copied,
    /// the pool keeps at most `SETS` times `WAYS` copies. The MC/DC cases
    /// of `Set::place` are the same page, a copy no longer current, a way
    /// not yet used, and the hand.
    #[test]
    fn a_stale_copy_gives_way_first_and_the_copies_are_bounded() {
        let (pool, file) = pool(2_048);
        let ids: Vec<PageId> = (0..1_600_u32).map(|_| pool.new_page(file).unwrap().0).collect();
        let set_of = |id: &PageId| BufferPool::page_hash(file, id.0).checked_shr(SHIFT).unwrap();
        let first = ids.iter().map(set_of).max_by_key(|&set| ids.iter().filter(|&id| set_of(id) == set).count()).unwrap();
        let mates: Vec<u64> = ids.iter().filter(|&id| set_of(id) == first).map(|id| id.0).take(WAYS + 2).collect();
        assert_eq!(mates.len(), WAYS + 2, "pages enough in one set");
        let held: Vec<Arc<[u8]>> = mates.iter().take(WAYS).map(|&id| copy(&pool, file, id).0).collect();
        drop(pool.write(file, PageId(mates[1])).unwrap());
        copy(&pool, file, mates[WAYS]);
        for (at, &id) in mates.iter().take(WAYS).enumerate().filter(|&(at, _)| at != 1) {
            assert!(Arc::ptr_eq(&held[at], &copy(&pool, file, id).0), "page {at} kept, the stale one gave way");
        }
        copy(&pool, file, mates[WAYS + 1]);
        assert!(!Arc::ptr_eq(&held[0], &copy(&pool, file, mates[0]).0), "the hand's way gave way, all current");
        for id in &ids {
            copy(&pool, file, id.0);
        }
        assert_eq!(pool.shared_copies(), 128, "as many as the frames allow, no more");
    }

    /// Verifies: [DESIGN] RULES.md D3706, D38. A pool made in a memory
    /// budget charges each copy it keeps to a reservation of its own, up
    /// to the most its frames allow, a sixteenth of them, and none past.
    #[test]
    fn copies_are_charged_to_the_budget_up_to_their_most() {
        let budget = MemoryBudget::new(1 << 30);
        let pool = BufferPool::in_budget(&budget, (64 * 4_096, 4_096), "pool").unwrap();
        let file = pool.add_pager(Arc::new(pager()));
        let reserved = budget.reserved();
        // A page new to the pool holds no bytes till written, and a copy
        // is charged the bytes it holds, so each is written with 1 KiB.
        let ids: Vec<u64> = (0..40_u32)
            .map(|_| {
                let (id, mut page) = pool.new_page(file).unwrap();
                *page = vec![1; 1_024];
                id.0
            })
            .collect();
        copy(&pool, file, ids[0]);
        assert_eq!(budget.reserved(), reserved + 1_024, "one copy charged");
        for &id in &ids {
            copy(&pool, file, id);
        }
        assert_eq!(pool.shared_copies(), 4, "a sixteenth of 64 frames");
        assert_eq!(budget.reserved(), reserved + 1_024 * 4, "charged up to the most, no more");
        drop(pool);
        assert_eq!(budget.reserved(), 0, "given back with the pool");
    }
}
