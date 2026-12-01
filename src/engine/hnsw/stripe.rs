//! \[DESIGN\] The locks of the nodes' lists (RULES.md D1567). A writer that
//! changes a node's list, as a back edge does, holds that node's lock, so
//! two writers of one list take turns, and writers of other lists go on
//! beside them. A node's lock is one of `STRIPES` mutexes, found by its id.
//! A writer holds one at a time and calls no plug-in while it does, so
//! none waits on another's and none is poisoned.

use std::sync::{Mutex, MutexGuard};

use super::graph::slot;
use crate::sync::lock_builtin;

/// \[DESIGN\] The node locks. A writer meets another on its stripe with the
/// odds of the other writers over the stripes. With 1,024 of them and the
/// 64 threads of the largest machine a fill is told of, that is 6 in 100
/// at most, and fewer than 1 in 300 on 4. Each is a word, so they take 8
/// KiB however many nodes there are. A power of two, so a stripe is the
/// id's low bits.
const STRIPES: usize = 1 << 10;

/// The node locks.
pub(super) struct Stripes(Box<[Mutex<()>]>);

impl Default for Stripes {
    fn default() -> Stripes {
        Stripes((0..STRIPES).map(|_| Mutex::new(())).collect())
    }
}

impl Stripes {
    /// Node `id`'s lock, held.
    pub(super) fn of(&self, id: u32) -> Option<MutexGuard<'_, ()>> {
        self.0.get(slot(id) & STRIPES.saturating_sub(1)).map(lock_builtin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1567. Nodes a stripe apart share a lock,
    /// held by one at a time, and nodes on other stripes do not.
    #[test]
    fn nodes_on_one_stripe_take_turns_and_others_do_not() {
        let stripes = Stripes::default();
        let held = stripes.of(3).expect("a stripe");
        assert!(stripes.0.get(3).is_some_and(|m| m.try_lock().is_err()), "held");
        assert!(stripes.0.get(4).is_some_and(|m| m.try_lock().is_ok()), "another stripe free");
        let same = u32::try_from(STRIPES).unwrap() + 3;
        assert!(stripes.0.get(slot(same) & (STRIPES - 1)).is_some_and(|m| m.try_lock().is_err()), "same stripe");
        drop(held);
        assert!(stripes.of(same).is_some());
        assert!(stripes.of(u32::MAX).is_some(), "every id has one");
    }
}
