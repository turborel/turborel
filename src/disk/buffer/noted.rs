//! \[DESIGN\] (RULES.md D1434) Reads through a note the reader keeps of
//! the frame a page was last found in. A scan reads the pages of a
//! group's chunks in the order of their zones, which it reads anyway. The
//! pool's hint of each page lies in a slot placed by its hash, in a table
//! far larger than a cache, so a read through it waits on memory for the
//! hint alone. A note kept in the zone is read with the zone.
//!
//! The note is a hint as the pool's are, and is read as they are. Its
//! frame is latched shared without waiting and checked to hold the page
//! and not be filling (`BufferPool::read_in_frame`). The latch keeps the
//! frame from eviction, and no pin is taken. A stale note or a busy frame
//! sends the read the way it would have gone, by the pool's hint and then
//! the locked way, and the note then names the frame found. What a frame
//! is evicted by, and what keeps it, is the same either way.

use std::sync::atomic::{AtomicU64, Ordering};

use super::{BufferPool, FileId, Key, PageRef};
use crate::error::Result;

/// The frame a page was last found in, plus one, or 0 for none. A copy
/// notes the same frame. It is shown as no more than its name, as what it
/// notes is a guess and no part of what keeps it.
#[derive(Default)]
pub struct FrameNote(AtomicU64);

impl std::fmt::Debug for FrameNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameNote")
    }
}

impl Clone for FrameNote {
    fn clone(&self) -> FrameNote {
        FrameNote(AtomicU64::new(self.0.load(Ordering::Relaxed)))
    }
}

impl FrameNote {
    /// The frame noted, if any.
    #[inline]
    fn frame(&self) -> Option<usize> {
        usize::try_from(self.0.load(Ordering::Relaxed).checked_sub(1)?).ok()
    }

    /// Notes frame `index`, written only when it says otherwise, so a note
    /// read by many threads keeps its cache line shared.
    #[inline]
    fn note(&self, index: usize) {
        let noted = u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1);
        if self.0.load(Ordering::Relaxed) != noted {
            self.0.store(noted, Ordering::Relaxed);
        }
    }
}

impl BufferPool {
    /// Holds page or block `id` of `file` for reading, as `read` does,
    /// found first in the frame `note` names, which then names the frame
    /// it was found in.
    ///
    /// # Errors
    ///
    /// As `read`.
    #[inline]
    pub fn read_noted(&self, file: FileId, id: u64, note: &FrameNote) -> Result<PageRef<'_>> {
        let key = Key { file, id };
        if let Some(page) = note.frame().and_then(|index| self.read_in_frame(key, index)) {
            return Ok(page);
        }
        let (page, _) = self.read_noting(key)?;
        note.note(page.frame.index);
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::disk::buffer::Clock;
    use crate::disk::buffer::hits::Kept;
    use crate::disk::encoding::Pipeline;
    use crate::disk::memory::MemoryFileSystem;
    use crate::disk::pager::{PageId, Pager};
    use crate::hash::HashFunction;
    use crate::hash::crc::{CRC32_ISCSI, Crc};

    /// A pool of `frames` frames over a pager file of its own, and the
    /// numbers of `count` pages of it, each holding its number.
    fn pages(frames: usize, count: u64) -> (BufferPool, FileId, Vec<u64>) {
        let hash: Arc<dyn HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
        let pager = Pager::create(&MemoryFileSystem::new(), Path::new("/n"), hash, Pipeline::none(), 4096).unwrap();
        let pool = BufferPool::new(frames, Box::new(Clock::new(frames))).unwrap();
        let file = pool.add_pager(Arc::new(pager));
        let ids = (0..count).map(|_| pool.new_page(file).map(|(id, _)| id.0).unwrap()).collect::<Vec<_>>();
        for &id in &ids {
            *pool.write(file, PageId(id)).unwrap() = id.to_le_bytes().to_vec();
        }
        pool.flush().unwrap();
        (pool, file, ids)
    }

    /// Verifies: [DESIGN] RULES.md D1434. A read through a note names the
    /// frame its page was found in, and the next read finds it there as a
    /// hit. A stale note, whose frame holds another page, reads the page it
    /// is asked for and then names its frame. A page held through its note
    /// keeps its frame by its latch alone, with no pin taken. An eviction
    /// sees the frame latched until it is let go, as for a page held
    /// through the pool's hint.
    #[test]
    fn a_read_through_a_note_finds_the_frame_noted_and_keeps_it_as_a_hint_would() {
        let (pool, file, ids) = pages(1, 2);
        let word = |page: &PageRef<'_>| u64::from_le_bytes(page[..8].try_into().unwrap());
        let note = FrameNote::default();
        assert_eq!(note.frame(), None);
        let first = pool.read_noted(file, ids[0], &note).unwrap();
        assert_eq!((word(&first), note.frame()), (ids[0], Some(first.frame.index)), "noted as found");
        drop(first);
        let hits = pool.hints.hits();
        let again = pool.read_noted(file, ids[0], &note).unwrap();
        assert_eq!((word(&again), pool.hints.hits()), (ids[0], hits + 1), "found in the frame noted");
        drop(again);
        let copied = note.clone();
        for &id in &ids[1..] {
            drop(pool.read(file, id).unwrap());
        }
        let stale = copied.frame().and_then(|index| pool.frames.get(index).and_then(crate::disk::buffer::Frame::key));
        assert_ne!(stale, Some(Key { file, id: ids[0] }), "its frame holds another page");
        let read = pool.read_noted(file, ids[0], &copied).unwrap();
        assert_eq!((word(&read), copied.frame()), (ids[0], Some(read.frame.index)), "the page asked for, noted again");
        drop(read);
        let other = FrameNote::default();
        drop(pool.read_noted(file, ids[1], &other).unwrap());
        let held = pool.read_noted(file, ids[1], &other).unwrap();
        let frame = held.frame;
        assert_eq!(frame.pins.load(Ordering::Acquire), 0, "no pin taken");
        assert!(matches!(frame.taken(), Err(Kept::Latched)), "kept by its latch");
        drop(held);
        assert!(frame.taken().is_ok(), "let go");
    }
}
