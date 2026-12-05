//! \[DESIGN\] The frames made dirty, and writing them back (RULES.md D30).
//! A flush visits the frames listed as made dirty since the last flush
//! took them, not every frame. Its cost follows the pages written, not the
//! pool's size, which may be a large share of the machine's memory.
//!
//! A frame is listed once, as it goes from clean to dirty. It stays listed
//! until a flush takes it, whatever it holds meanwhile. A frame whose page
//! is evicted or freed is found clean then and passed over. So the list
//! holds each frame at most once, however many pages pass through it. A
//! pool that is never flushed, such as a spill area's, lists each frame
//! once and never again.
//!
//! A flush clears a frame's mark before it looks whether the frame is
//! dirty. A writer marks it dirty before it looks whether it is listed.
//! All four steps are in one total order (`SeqCst`). So either the writer
//! sees the mark cleared and lists the frame again, or the flush sees it
//! dirty. A frame held for writing that is dirty already is listed, or is
//! being flushed by a flush that copies it under its latch once the writer
//! lets go. So it is not looked at again, and writing a page over and over
//! costs no list work.
//!
//! A flush writes the pages by file, and by page within each file, not in
//! the order they were made dirty. A database past FILES.MAX_OPEN closes
//! one file to open another, syncing it first if it was written (D56), so
//! a flush that went from one file to another at each page would pay an
//! open and a sync for each. By file it opens each once (RULES.md D3703).

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use crate::disk::buffer::{BufferPool, FileId, Frame, Key, Pin, Source};
use crate::disk::io::Durability;
use crate::error::Result;
use crate::sync::lock_builtin;

/// \[DESIGN\] Shards of the list of frames made dirty, by frame, so threads
/// writing different pages seldom take one lock.
const DIRTY_SHARDS: usize = 64;

/// One shard of the list, alone on its cache lines.
#[repr(align(128))]
#[derive(Default)]
struct DirtyShard(Mutex<Vec<usize>>);

/// The frames made dirty since a flush took them, by shard.
pub(in crate::disk::buffer) struct Dirtied {
    shards: Box<[DirtyShard]>,
}

impl Default for Dirtied {
    fn default() -> Dirtied {
        Dirtied { shards: (0..DIRTY_SHARDS).map(|_| DirtyShard::default()).collect() }
    }
}

impl Dirtied {
    /// Lists frame `index`.
    fn push(&self, index: usize) {
        let at = index.checked_rem(self.shards.len()).unwrap_or_default();
        if let Some(shard) = self.shards.get(at) {
            lock_builtin(&shard.0).push(index);
        }
    }

    /// The frames listed, the list left empty.
    fn take(&self) -> Vec<usize> {
        let mut all = Vec::new();
        for shard in &self.shards {
            all.append(&mut lock_builtin(&shard.0));
        }
        all
    }
}

impl BufferPool {
    /// Marks `frame`, latched exclusively, dirty, and lists it if it was
    /// clean. A dirty one is listed already, or is being flushed by a flush
    /// that copies it once this latch is let go.
    pub(super) fn dirty_latched(&self, frame: &Frame) {
        if !frame.dirty.load(Ordering::SeqCst) {
            self.made_dirty(frame);
        }
    }

    /// Marks `frame` dirty, and lists it unless it is listed.
    pub(super) fn made_dirty(&self, frame: &Frame) {
        frame.dirty.store(true, Ordering::SeqCst);
        if !frame.listed.load(Ordering::SeqCst) && !frame.listed.swap(true, Ordering::SeqCst) {
            self.dirtied.push(frame.index);
        }
    }

    /// The frames listed as made dirty, the list left empty, each still
    /// marked listed. The caller clears each mark as it looks at it
    /// (`capture.rs`).
    pub(super) fn dirtied_taken(&self) -> Vec<usize> {
        self.dirtied.take()
    }

    /// Lists frames `rest` again, taken and not looked at, still marked.
    pub(super) fn dirtied_put_back<'a>(&self, rest: impl Iterator<Item = &'a usize>) {
        rest.for_each(|&index| self.dirtied.push(index));
    }

    /// Writes back every dirty page. A page is copied under its shared latch
    /// and written with no lock held. One written to again meanwhile stays
    /// dirty. A frame being filled is waited for first, because the dirty
    /// page it held may be being written back, no longer marked dirty.
    ///
    /// # Errors
    ///
    /// The first error of writing a page back. That page stays dirty.
    pub fn flush(&self) -> Result<()> {
        self.flush_visiting().map(|_| ())
    }

    /// `flush`, and the frames it visited, those listed as made dirty.
    pub(in crate::disk::buffer) fn flush_visiting(&self) -> Result<usize> {
        let mut listed = self.dirtied.take();
        // Written by file and by page within it, so each file's pages go
        // together (RULES.md D3703). Each frame's page is read once, before
        // the sort compares any, as other threads may change it (D3690).
        // One changed meanwhile is still written, out of its place.
        listed.sort_by_cached_key(|&index| self.frames.get(index).and_then(Frame::key).map(|key| (key.file.0, key.id)));
        for (at, frame) in listed.iter().filter_map(|&index| self.frames.get(index)).enumerate() {
            frame.listed.store(false, Ordering::SeqCst);
            if let Err(e) = self.flush_frame(frame) {
                // This frame is listed again if still dirty, and those not
                // looked at yet are put back as they were, listed.
                if frame.dirty.load(Ordering::SeqCst) {
                    self.made_dirty(frame);
                }
                self.dirtied_put_back(listed.iter().skip(at.saturating_add(1)));
                return Err(e);
            }
        }
        // Frames a shrink left past the bound are clean now, so let go
        // (`resize.rs`, RULES.md D2521).
        self.retire_over();
        Ok(listed.len())
    }

    /// Writes back the page `frame` holds, if it is dirty.
    fn flush_frame(&self, frame: &Frame) -> Result<()> {
        frame.settled();
        let Some(key) = self.pin_dirty(frame)? else { return Ok(()) };
        let pin = Pin(frame);
        frame.settled();
        let content = {
            let latch = frame.content.read().map_err(crate::sync::poisoned)?;
            frame.dirty.store(false, Ordering::SeqCst);
            latch.clone()
        };
        if let Err(e) = self.write_back(key, &content) {
            frame.dirty.store(true, Ordering::SeqCst);
            return Err(e);
        }
        drop(pin);
        Ok(())
    }

    /// The page `frame` holds, pinned under its shard, if it is dirty.
    pub(super) fn pin_dirty(&self, frame: &Frame) -> Result<Option<Key>> {
        let Some(key) = frame.key() else { return Ok(None) };
        let _map = self.shared_map(key)?;
        let dirty = frame.key() == Some(key) && frame.dirty.load(Ordering::SeqCst);
        if dirty {
            frame.pins.fetch_add(1, Ordering::AcqRel);
        }
        Ok(dirty.then_some(key))
    }

    /// Writes back every dirty page, then syncs `file` as `durability` says.
    ///
    /// # Errors
    ///
    /// As `flush`; SQLCODE -910 if `file` is not registered; the errors of
    /// the file's sync.
    pub fn sync(&self, file: FileId, durability: Durability) -> Result<()> {
        self.flush()?;
        match self.source(file)? {
            Source::Pages(pager) => pager.sync(durability),
            Source::Blocks(blocks) => blocks.sync(durability),
            Source::Held(held) => held.upgrade().map_or(Ok(()), |blocks| blocks.sync(durability)),
        }
    }
}

// Unit tests of a flush's order (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
