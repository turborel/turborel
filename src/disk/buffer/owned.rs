//! \[DESIGN\] A page owned by one writer at a time (RULES.md D503). A
//! structure whose readers lock nothing keeps its writers apart by node,
//! and the frame holding the node is the place for that lock. It is one
//! word beside the latch, taken by one atomic exchange when no one else
//! holds it. No table of held locks is shared by every writer of the file.
//! The frame stays pinned while owned, so it holds the same page all
//! along.
//!
//! Ownership is not the latch. A writer owns a node across its reads and
//! its write, and readers read it meanwhile under the latch. A writer that
//! finds the page owned waits on the frame's signal. The owner wakes it
//! only if someone waits. Waiters are counted before the wait is checked,
//! so a release never misses a writer and costs nothing when none waits.
//!
//! The owner reads and writes its page through the frame it owns
//! (RULES.md D840). The frame is pinned to the page for as long as it is
//! owned, so the reads and the write of a change to the node look in no
//! page table, lock no shard and hash no hint.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use super::{BufferPool, FileId, Frame, Key, PageMut, PageRef, Pin};
use crate::disk::pager::PageId;
use crate::error::Result;
use crate::sync::lock_builtin;

/// A page owned, released when dropped, the ownership before the pin.
pub struct Owned<'a> {
    frame: &'a Frame,
    _pin: Pin<'a>,
    /// The page owned.
    pub id: PageId,
    /// Its file.
    file: FileId,
    waited: bool,
}

impl Owned<'_> {
    /// Whether another writer held the page when it was asked for.
    pub fn waited(&self) -> bool {
        self.waited
    }

    /// The waits for the page counted since it was last `settle`d. The
    /// count is the frame's and stays with the frame.
    pub fn contended(&self) -> u32 {
        self.frame.contended.load(Ordering::Relaxed)
    }

    /// Clears the count of waits for the page.
    pub fn settle(&self) {
        self.frame.contended.store(0, Ordering::Relaxed);
    }
}

impl BufferPool {
    /// Owns page `id` of pager file `file`, waiting while another writer
    /// owns it, its frame pinned meanwhile.
    ///
    /// # Errors
    ///
    /// As `write`.
    pub fn own(&self, file: FileId, id: PageId) -> Result<Owned<'_>> {
        self.pager(file)?;
        let (frame, _) = self.hold(Key { file, id: id.0 }, super::pool::Fill::Read)?;
        let pin = Pin(frame);
        let waited = frame.own();
        Ok(Owned { frame, _pin: pin, id, file, waited })
    }

    /// \[DESIGN\] (RULES.md D3871) As `own`, if no other writer owns the
    /// page now, and none otherwise, with no wait. For a change that may
    /// be put off, as a hint's repair may.
    ///
    /// # Errors
    ///
    /// As `write`.
    pub fn own_if_free(&self, file: FileId, id: PageId) -> Result<Option<Owned<'_>>> {
        self.pager(file)?;
        let (frame, _) = self.hold(Key { file, id: id.0 }, super::pool::Fill::Read)?;
        let pin = Pin(frame);
        if frame.owned.compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed).is_err() {
            return Ok(None);
        }
        Ok(Some(Owned { frame, _pin: pin, id, file, waited: false }))
    }

    /// The page `owned` owns, held for writing as `write` holds it, through
    /// the frame it owns. The page table is used only if `owned` is of
    /// another pool.
    ///
    /// # Errors
    ///
    /// As `write`, for a page owned in another pool.
    pub fn write_owned<'a>(&'a self, owned: &Owned<'a>) -> Result<PageMut<'a>> {
        let frame = owned.frame;
        if !self.frames.get(frame.index).is_some_and(|mine| std::ptr::eq(mine, frame)) {
            return self.write(owned.file, owned.id);
        }
        // Pinned once more, for the guard, as `hold` pins the frame it gives.
        frame.pins.fetch_add(1, Ordering::AcqRel);
        Ok(self.held_for_writing(frame))
    }
}

impl<'a> Owned<'a> {
    /// The page owned, held for reading through its frame, latched shared.
    /// The latch keeps the frame, as a read found by its hint is kept, so
    /// the guard takes no pin of its own.
    pub fn read(&self) -> PageRef<'a> {
        PageRef { content: self.frame.content.read().unwrap_or_else(PoisonError::into_inner), frame: self.frame, _pin: None }
    }
}

impl Frame {
    /// Takes the frame's ownership, and says whether it waited for it.
    fn own(&self) -> bool {
        if self.owned.compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed).is_ok() {
            return false;
        }
        self.owners_waiting.fetch_add(1, Ordering::SeqCst);
        self.contended.fetch_add(1, Ordering::Relaxed);
        let waiting = lock_builtin(&self.waiting);
        let waiting = self
            .changed
            .wait_while(waiting, |()| self.owned.compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed).is_err())
            .unwrap_or_else(PoisonError::into_inner);
        drop(waiting);
        self.owners_waiting.fetch_sub(1, Ordering::SeqCst);
        true
    }

    /// Gives the ownership up, waking those waiting for it. A waiter
    /// counted itself before it looked, and looks under the lock taken
    /// here, so it either sees the page free or is woken.
    fn disown(&self) {
        self.owned.store(false, Ordering::SeqCst);
        if self.owners_waiting.load(Ordering::SeqCst) > 0 {
            drop(lock_builtin(&self.waiting));
            self.changed.notify_all();
        }
    }
}

impl Drop for Owned<'_> {
    fn drop(&mut self) {
        self.frame.disown();
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use crate::disk::buffer::{BufferPool, Clock};
    use crate::disk::encoding::Pipeline;
    use crate::disk::memory::MemoryFileSystem;
    use crate::disk::pager::Pager;
    use crate::hash::HashFunction;
    use crate::hash::crc::{CRC32_ISCSI, Crc};

    /// Verifies: [DESIGN] RULES.md D503. Writers owning one page take turns.
    /// Each change they make under ownership, read then written, is kept,
    /// and the waits are counted.
    #[test]
    fn owners_of_a_page_take_turns() {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/o"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(8, Box::new(Clock::new(8))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let id = {
            let (id, mut page) = pool.new_page(file).unwrap();
            *page = vec![0; 8];
            id
        };
        let waits = AtomicU64::new(0);
        let add = || {
            let owned = pool.own(file, id).unwrap();
            let n = u64::from_le_bytes(pool.read(file, id.0).unwrap()[..8].try_into().unwrap());
            thread::yield_now();
            pool.write(file, id).unwrap()[..8].copy_from_slice(&(n + 1).to_le_bytes());
            waits.fetch_add(u64::from(owned.waited()), Ordering::Relaxed);
        };
        thread::scope(|s| {
            for _ in 0..4_u8 {
                s.spawn(|| (0..500_u16).for_each(|_| add()));
            }
        });
        assert_eq!(u64::from_le_bytes(pool.read(file, id.0).unwrap()[..8].try_into().unwrap()), 2000);
        let owned = pool.own(file, id).unwrap();
        assert!(!owned.waited());
        assert_eq!(u64::from(owned.contended()), waits.load(Ordering::Relaxed));
        owned.settle();
        assert_eq!(owned.contended(), 0);
    }

    /// Verifies: [DESIGN] RULES.md D3871. A page another writer owns is not
    /// owned by `own_if_free`, which waits for nothing. Once it is let go
    /// it is.
    #[test]
    fn a_page_owned_is_not_owned_if_free_until_let_go() {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/f"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(8, Box::new(Clock::new(8))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let id = pool.new_page(file).unwrap().0;
        let owned = pool.own(file, id).unwrap();
        assert!(pool.own_if_free(file, id).unwrap().is_none(), "owned by another");
        drop(owned);
        let free = pool.own_if_free(file, id).unwrap();
        assert!(free.as_ref().is_some_and(|o| !o.waited()), "free, and no wait");
        drop(free);
        assert!(!pool.own(file, id).unwrap().waited(), "let go");
    }
}
