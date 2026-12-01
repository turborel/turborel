//! \[EXTENSION\] A user's share of the executor's workers (RULES.md D290,
//! D1486). A user's WORKER LIMIT bounds how many of the pool's workers
//! serve its statements at once, all its sessions together. A run of
//! morsels takes a place of the share for each morsel a worker runs for it
//! and gives it back as the morsel ends (`exec/parallel/run.rs`). The
//! statement's own thread takes none, as it is its session's, so a
//! statement never waits on the share and a share of 0 runs a user's
//! statements on their own threads alone.
//!
//! The places held are one count, alone on its cache lines (RULES.md
//! D782), so the workers of other users never take the line it is on. A
//! user with no WORKER LIMIT has no share, and its runs count nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::sync::Alone;

/// The places of a share held now, by the workers of every statement of
/// one user's.
#[derive(Debug, Default)]
pub(crate) struct Held(Alone<AtomicUsize>);

/// \[EXTENSION\] A share of the workers, as a statement's run reads it. It
/// is the places its user's statements hold, and how many they may.
#[derive(Debug, Clone)]
pub(crate) struct Share {
    held: Arc<Held>,
    most: usize,
}

impl Share {
    /// The share of `most` workers whose places `held` counts.
    pub(crate) fn new(held: &Arc<Held>, most: usize) -> Share {
        Share { held: Arc::clone(held), most }
    }

    /// Whether a worker more may serve the user's statements now.
    pub(crate) fn room(&self) -> bool {
        self.held.0.load(Ordering::Acquire) < self.most
    }

    /// Takes a place for a worker's morsel, if one is free. A place taken is
    /// given back by `give`.
    pub(crate) fn take(&self) -> bool {
        below(&self.held.0, self.most).is_some()
    }

    /// Gives back a place `take` took.
    pub(crate) fn give(&self) {
        self.held.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Adds one to `count` if it is below `limit`, and returns what it was.
pub(crate) fn below(count: &AtomicUsize, limit: usize) -> Option<usize> {
    let mut seen = count.load(Ordering::Acquire);
    loop {
        if seen >= limit {
            return None;
        }
        match count.compare_exchange_weak(seen, seen.saturating_add(1), Ordering::AcqRel, Ordering::Acquire) {
            Ok(was) => return Some(was),
            Err(now) => seen = now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1486. A share of two takes two places
    /// and refuses a third until one is given back. Two shares of one user's
    /// count the same places, as its sessions' runs do. A share of 0 takes
    /// none. MC/DC of a take is room left (taken) against none (refused).
    #[test]
    fn a_share_takes_no_more_places_than_its_most() {
        let held = Arc::new(Held::default());
        let (first, second) = (Share::new(&held, 2), Share::new(&held, 2));
        assert!(first.room() && first.take());
        assert!(second.take(), "the user's other run counts the same places");
        assert!(!first.room() && !first.take() && !second.take(), "none left");
        first.give();
        assert!(second.room() && second.take());
        assert!(!Share::new(&Arc::new(Held::default()), 0).take(), "a share of 0 takes none");
    }
}
