//! \[DESIGN\] Hooks a test holds a read or write of a store's file at, so
//! it puts or sweeps the file between two steps of it, and the check of
//! the count of unsynced bytes (RULES.md D2720, D2721). They are not part
//! of the product, and only the `test-hooks` feature builds them.

use std::cell::RefCell;
use std::sync::Arc;

use super::StoreFileSystem;
use super::tree::CHUNK_BYTES;
use crate::error::Result;
use crate::sync::lock;

/// \[DESIGN\] Where a read or write of a store's file is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    /// Once the place of a chunk's bytes is taken, before they are fetched
    /// from it, by a read or by a write that copies the chunk.
    Taken,
    /// Once a chunk not held unsynced is fetched to be copied, before the
    /// copy is held.
    Fetched,
    /// Once a chunk's piece of the write is written and the file's lock
    /// let go, before the write returns or goes on to the next chunk.
    Written,
}

/// A pause and what runs there.
type Due = Option<(Pause, Box<dyn FnOnce()>)>;

std::thread_local! {
    /// What this thread runs first where its next write reaches the pause.
    static PAUSE: RefCell<Due> = const { RefCell::new(None) };
}

/// \[DESIGN\] Runs `pause` on this thread once its next read or write of
/// a store's file reaches `at`, with no lock of the file held.
pub fn pause_next_write(at: Pause, pause: Box<dyn FnOnce()>) {
    PAUSE.with(|slot| slot.replace(Some((at, pause))));
}

/// Runs what this thread was given to run at `at`, if it was.
pub(crate) fn paused(at: Pause) {
    match PAUSE.with(RefCell::take) {
        Some((p, pause)) if p == at => pause(),
        other => {
            PAUSE.with(|slot| slot.replace(other));
        }
    }
}

impl StoreFileSystem {
    /// \[DESIGN\] The bytes its cache counts held unsynced, and the bytes
    /// of the chunks its open spaces' files hold unsynced or are putting
    /// (RULES.md D2720). They are equal whenever no write, put or removal
    /// is under way, and both none once every database on it is closed.
    /// The count never goes below zero, so a count that drifts is silent
    /// in the product, and a test that compares the two finds it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn unsynced_bytes(&self) -> Result<(usize, usize)> {
        let counted = self.shared.cache.dirty();
        let spaces: Vec<Arc<super::space::Space>> = lock(&self.shared.spaces)?.values().cloned().collect();
        let mut chunks = 0_usize;
        for space in spaces {
            let files: Vec<Arc<super::file::StoredFile>> = space.live()?.files.values().cloned().collect();
            for file in files {
                let st = file.state()?;
                chunks = chunks.saturating_add(st.dirty.len()).saturating_add(st.flying.len());
            }
        }
        Ok((counted, chunks.saturating_mul(CHUNK_BYTES)))
    }
}
