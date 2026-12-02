//! \[DESIGN\] Hooks a test holds a write of a store's file at, so it puts
//! the file between two steps of the write (RULES.md D2720). They are not
//! part of the product, and only the `test-hooks` feature builds them.

use std::cell::RefCell;

/// \[DESIGN\] Where a write of a store's file is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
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

/// \[DESIGN\] Runs `pause` on this thread once its next write of a store's
/// file reaches `at`, with no lock of the file held.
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
