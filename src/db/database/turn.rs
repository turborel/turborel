//! One thread's turn to change the definitions (`Database::take_turn`).

use std::sync::PoisonError;
use std::thread;

use super::{Database, Shared};
use crate::error::{Code, Result, SqlError, fail};
use crate::sync::lock;

/// One thread's turn to change the definitions. Dropping it ends the turn.
pub(super) struct Turn<'a> {
    pub(super) shared: &'a Shared,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        // The slot is only ever set and cleared, so a lock poisoned by a
        // panicking thread still guards a valid slot.
        let mut changing = self.shared.changing.lock().unwrap_or_else(PoisonError::into_inner);
        *changing = None;
        self.shared.turn_ended.notify_one();
    }
}

impl Database {
    /// Waits until no other thread is changing the definitions, then takes
    /// the turn.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if this thread holds the turn already, or a panicking
    /// thread poisoned its lock.
    pub(super) fn take_turn(&self) -> Result<Turn<'_>> {
        let me = thread::current().id();
        let mut changing = lock(&self.0.changing)?;
        while let Some(owner) = *changing {
            if owner == me {
                return fail(
                    Code::Api,
                    "[DESIGN] the definitions are already being changed on this thread: a plug-in or closure called back (RULES.md R-ERR-4)",
                );
            }
            changing = self.0.turn_ended.wait(changing).map_err(|_| poisoned_turn())?;
        }
        *changing = Some(me);
        Ok(Turn { shared: &self.0 })
    }
}

/// The error for a turn whose lock a panicking thread poisoned.
fn poisoned_turn() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a thread panicked while changing the definitions (RULES.md D27)")
}
