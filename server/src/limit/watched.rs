//! \[DESIGN\] A setting a request reads, kept with the count of the
//! database's snapshots published when it was read, and read again only
//! once that count has moved (RULES.md D4000). Every change of a setting
//! publishes a snapshot, so the value kept is the setting's while the
//! count holds, as a session's own copy of the snapshot is (D780). A read
//! of it then writes nothing, where a read of the setting takes the
//! snapshot's lock and its count of references, a line every statement of
//! the database reads beside.
//!
//! The value and its count are two words. A reader takes the value only
//! between two reads that find the same count, as a sequence lock's reader
//! does, every word an atomic so no read races a write (Boehm, "Can
//! Seqlocks Get Along with Programming Language Memory Models?", MSPC
//! 2012). A writer, under a lock taken only to write, clears the count
//! before it writes the value and sets it after.
//! So a value taken is the one written with that count, never one half
//! written or another writer's.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// The count kept while no value is, as no count of publications reaches
/// it.
const NONE: u64 = u64::MAX;

/// A setting's value, and the count of publications it was read at.
pub(super) struct Watched {
    /// The count of publications the value was read at, `NONE` while
    /// none is kept or one is being written.
    at: AtomicU64,
    value: AtomicUsize,
    /// Taken only to write, so writers take turns.
    writing: Mutex<()>,
}

impl Default for Watched {
    fn default() -> Watched {
        Watched { at: AtomicU64::new(NONE), value: AtomicUsize::new(0), writing: Mutex::new(()) }
    }
}

impl Watched {
    /// The value kept if it was read at `publications`, the count now.
    /// Else `read`'s, kept with that count. The caller reads the count
    /// before `read` reads the setting, and a publication moves the count
    /// after its snapshot is in place, so a value is never kept with a
    /// count newer than the snapshot it was read from.
    pub(super) fn read(&self, publications: u64, read: impl FnOnce() -> usize) -> usize {
        if publications != NONE && self.at.load(Ordering::SeqCst) == publications {
            let value = self.value.load(Ordering::SeqCst);
            if self.at.load(Ordering::SeqCst) == publications {
                return value;
            }
        }
        let value = read();
        // Nothing panics while it is held, so a poisoned lock is whole.
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        self.at.store(NONE, Ordering::SeqCst);
        self.value.store(value, Ordering::SeqCst);
        self.at.store(publications, Ordering::SeqCst);
        value
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// Verifies: [DESIGN] RULES.md D4000. A setting is read once while the
    /// count of publications holds, and read again once it moves. MC/DC of
    /// the kept value's use: the count it was kept at equal to the count
    /// now (kept) against unequal (read again), and none kept (read).
    #[test]
    fn a_setting_is_read_again_only_once_a_snapshot_is_published() {
        let watched = Watched::default();
        let reads = Cell::new(0_u32);
        let read = |value: usize| {
            reads.set(reads.get().saturating_add(1));
            value
        };
        assert_eq!(watched.read(5, || read(16)), 16, "none kept");
        assert_eq!(watched.read(5, || read(99)), 16, "kept at this count");
        assert_eq!(reads.get(), 1);
        assert_eq!(watched.read(6, || read(32)), 32, "published since");
        assert_eq!(watched.read(6, || read(99)), 32);
        assert_eq!(reads.get(), 2);
    }

    /// Verifies: [DESIGN] RULES.md D4000. The count no publication reaches
    /// keeps nothing, so a value is never taken as read at it.
    #[test]
    fn the_count_that_marks_none_kept_is_never_taken_as_one() {
        let watched = Watched::default();
        assert_eq!(watched.read(NONE, || 7), 7);
        assert_eq!(watched.read(NONE, || 8), 8, "read again");
    }
}
