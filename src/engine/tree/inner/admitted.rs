//! \[DESIGN\] Which inner nodes a thread copies (RULES.md D3705). A node
//! read latched is copied only at its second latched read that finds it
//! at the stamp the first left. Until then the thread keeps only the
//! node's page and stamp, a ghost, as 2Q's A1out queue keeps the
//! identifiers of pages and not their contents (Johnson and Shasha, "2Q:
//! A Low Overhead High Performance Buffer Management Replacement
//! Algorithm", VLDB 1994). So the root and the levels near it, which
//! every descent of the tree reads, are copied at once, and a node of a
//! level too wide for the copies to hold, read once in many descents, is
//! read in place under its latch and never copied.
//!
//! A thread keeps `GHOSTS` ghosts, each in the place its page's hash
//! gives, found with one hash and no map. A page new to a place takes it.

use std::cell::RefCell;

use crate::disk::buffer::{FileId, Stamp};

/// \[DESIGN\] The ghosts a thread keeps, as many as the copies it keeps
/// (RULES.md D807). So a node read again before the thread has read as
/// many other inner nodes as its copies hold, the reads in which the clock
/// would have spared its copy, is still known when it comes back. It is a
/// power of two, as a place is the top bits of a hash.
const GHOSTS: usize = 256;
/// The bits of a hash that are not a place.
const SHIFT: u32 = u64::BITS - GHOSTS.trailing_zeros();

/// A node read latched once: its page and the stamp it was read with.
type Ghost = (FileId, u64, Stamp);

thread_local! {
    static SEEN: RefCell<Vec<Option<Ghost>>> = const { RefCell::new(Vec::new()) };
}

/// Whether the thread has read page `id` of `file`, whose hash is `hash`
/// (`BufferPool::page_hash`), latched with `stamp` already, so it is to be
/// copied now. If not, the read is kept as the page's ghost, in place of
/// whatever ghost had its place.
pub(super) fn again((file, id, stamp): Ghost, hash: u64) -> bool {
    SEEN.with(|seen| {
        let Ok(mut seen) = seen.try_borrow_mut() else { return false };
        if seen.is_empty() {
            seen.resize(GHOSTS, None);
        }
        let place = usize::try_from(hash.checked_shr(SHIFT).unwrap_or_default()).unwrap_or_default();
        let Some(slot) = seen.get_mut(place) else { return false };
        if *slot == Some((file, id, stamp)) {
            *slot = None;
            return true;
        }
        *slot = Some((file, id, stamp));
        false
    })
}
