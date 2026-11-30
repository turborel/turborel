//! \[DESIGN\] The archiver's turn. Its rounds take turns, so `archive_now`
//! and the archive job never read the same last record archived and write
//! one record twice (RULES.md D163). A turn is a flag, not a lock held, so
//! no lock is held across the target, a plug-in (RULES.md R-ERR-4).

use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};

use crate::error::{Code, Result, SqlError};
use crate::sync::{lock, lock_builtin};

/// Which thread has the archiver's turn, if one has.
#[derive(Default)]
pub(super) struct Rounds {
    holder: Mutex<Option<ThreadId>>,
    ended: Condvar,
}

/// A turn taken, given up as it is dropped.
pub(super) struct Turn<'r>(&'r Rounds);

impl Rounds {
    /// Waits for the turn and takes it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if this thread has the turn already, as when a target
    /// calls back, or if a thread panicked holding the flag.
    pub(super) fn take(&self) -> Result<Turn<'_>> {
        let me = thread::current().id();
        let mut holder = lock(&self.holder)?;
        while let Some(owner) = *holder {
            if owner == me {
                return Err(SqlError::new(
                    Code::Api,
                    "[DESIGN] the archiver's round was called back from its own target (RULES.md R-ERR-4)",
                ));
            }
            holder = self.ended.wait(holder).map_err(|_| SqlError::new(Code::Api, "[DESIGN] a thread panicked in the archiver's turn"))?;
        }
        *holder = Some(me);
        Ok(Turn(self))
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        // The flag is only set and cleared under this lock, never across a
        // call that could panic, so it is used as it is.
        *lock_builtin(&self.0.holder) = None;
        self.0.ended.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md R-ERR-4. A thread that has the
    /// archiver's turn and asks for it again is refused, not deadlocked.
    /// The turn given up, it is taken again.
    #[test]
    fn a_turn_taken_twice_on_one_thread_is_refused() {
        let rounds = Rounds::default();
        let turn = rounds.take().unwrap();
        assert_eq!(rounds.take().err().map(|e| e.code), Some(Code::Api));
        drop(turn);
        assert!(rounds.take().is_ok());
    }
}
