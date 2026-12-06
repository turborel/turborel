//! \[DESIGN\] (RULES.md D3858) Holders of memory that give it back when
//! the budget is short. A cache holds memory only to save work, so a
//! reservation a statement needs comes before it. A holder that may give
//! back what it holds registers with its budget as yielding (`Yields`).
//! A reservation the limit refuses asks the yielding holders, in the order
//! they registered, to give back the bytes it is short of, and is tried
//! again once. So the caches shrink first under pressure, and a statement
//! is refused only once they have given back what they could, as a buffer
//! pool gives up the pages it caches before the work that needs frames
//! (Effelsberg and Härder, "Principles of Database Buffer Management", ACM
//! TODS 1984).
//!
//! A holder gives back what it can without waiting. One busy at the time,
//! as one whose own reservation is being refused, gives nothing, so a
//! holder never waits on itself. A holder dropped is passed over and
//! forgotten.

use std::sync::{Mutex, Weak};

use crate::sync::lock_builtin;

/// \[DESIGN\] (RULES.md D3858) A holder of memory reserved of a budget
/// that it may give back, as a cache does.
pub trait Yields: Send + Sync {
    /// Gives back at least `bytes` of what it holds, if it can without
    /// waiting, by dropping or shrinking its reservations. It gives the
    /// bytes it gave back, 0 if it is busy or holds none.
    fn give_back(&self, bytes: usize) -> usize;
}

/// The yielding holders of a budget, in the order they registered.
#[derive(Default)]
pub(super) struct Yielding(Mutex<Vec<Weak<dyn Yields>>>);

impl std::fmt::Debug for Yielding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Yielding")
    }
}

impl Yielding {
    /// Registers `holder`, once however often it is registered, as a cache
    /// shared by stores made again is.
    pub(super) fn register(&self, holder: Weak<dyn Yields>) {
        let mut list = lock_builtin(&self.0);
        if !list.iter().any(|h| h.ptr_eq(&holder)) {
            list.push(holder);
        }
    }

    /// Asks the holders, in order, to give back `bytes` in all, and gives
    /// what they gave. Those dropped are forgotten. None is asked while
    /// the list's lock is held, so a holder may reserve or register as it
    /// gives back.
    pub(super) fn ask(&self, bytes: usize) -> usize {
        let holders: Vec<Weak<dyn Yields>> = {
            let mut list = lock_builtin(&self.0);
            list.retain(|h| h.strong_count() > 0);
            list.clone()
        };
        let mut given = 0_usize;
        for holder in holders.iter().filter_map(Weak::upgrade) {
            if given >= bytes {
                break;
            }
            given = given.saturating_add(holder.give_back(bytes.saturating_sub(given)));
        }
        given
    }
}

#[cfg(test)]
mod tests;
