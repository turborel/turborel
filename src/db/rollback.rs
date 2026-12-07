//! Rolling back a session's transaction, and ending the session's last
//! one [X3.135-1986 §7.1 GR2, §8.9].

mod branch;

pub(super) use branch::spreads;

use super::area::commands;
use super::{Session, State};
use crate::error::{Result, SqlState};
use crate::txn::SessionEnd;

impl Session {
    /// [X3.135-1986 §8.9] ROLLBACK WORK.
    ///
    /// # Errors
    ///
    /// SQLCODE -914 if a change could not be undone; the transaction still ends,
    /// and the tables concerned are damaged (RULES.md D19). SQLCODE -910 if
    /// called back from a plug-in.
    pub fn rollback(&self) -> Result<()> {
        let call = self.enter()?;
        self.emptied((commands::ROLLBACK_WORK, commands::UNRECOGNIZED));
        self.diagnosed(self.db.noted(self.rollback_in(call.state())), |()| SqlState::SUCCESSFUL_COMPLETION)
    }

    /// [X3.135-1986 §7.1 GR2, ISO/IEC 9075:1992 §20.1 GR2a] Ends the
    /// session's transaction after its last statement. It is committed or
    /// rolled back as SESSION.COMMIT_AT_END says. It is rolled back if a
    /// constraint is not satisfied, or if a statement of it failed with an
    /// unrecoverable error (RULES.md D1415). Its failure is returned, where
    /// dropping the session would lose it. A server calls this when its
    /// client terminates the session, so the session has no transaction left
    /// to end when it is dropped.
    ///
    /// # Errors
    ///
    /// As `commit`'s, or `rollback`'s, as SESSION.COMMIT_AT_END says.
    pub fn end(&self) -> Result<()> {
        let ending = self.ending(self.enter()?.state());
        match ending {
            SessionEnd::Commit => self.commit(),
            SessionEnd::Rollback => self.rollback(),
        }
    }

    /// How its transaction ends as the session ends, as SESSION.COMMIT_AT_END
    /// says. It is rolled back once a statement of it failed with an
    /// unrecoverable error (RULES.md D1415).
    pub(super) fn ending(&self, st: &State) -> SessionEnd {
        // [ISO/IEC 9075:1992 §20.1 GR2a] "If an unrecoverable error has
        // occurred ... then a <rollback statement> is performed."
        if self.current_transaction().is_some_and(|tx| tx.failed_unrecoverably()) {
            return SessionEnd::Rollback;
        }
        self.session_end(st)
    }

    /// \[DESIGN\] RULES.md D1259. Ends its transaction as the session is
    /// dropped with no call to enter. That happens when its database was
    /// retired or opened again since, or when a call's entry failed part
    /// way. Its cursors are closed and the definitions it changed forgotten,
    /// as `rollback_in` does. Its transaction is rolled back in memory here
    /// (`Txn::abandon`), whoever else still holds it.
    pub(super) fn end_unentered(&self) {
        let ending = self.end_transaction();
        self.ran();
        if let Some(staged) = self.take_staged() {
            staged.discard();
        }
        if let Some(tx) = ending {
            tx.abandon();
        }
    }

    /// ROLLBACK's work in the snapshot `st`.
    pub(super) fn rollback_in(&self, st: &State) -> Result<()> {
        // The changes of definitions are forgotten. The published definitions
        // have the storage of every table its changes are undone in.
        let ending = self.end_transaction();
        let id = ending.as_ref().map(|tx| tx.id);
        let ended = match (ending, self.take_staged()) {
            (Some(tx), None) => st.rollback_spanning(&tx),
            (Some(tx), Some(staged)) => {
                staged.discard();
                self.db.snapshot().and_then(|published| published.rollback(&tx))
            }
            (None, _) => return Ok(()),
        };
        // [X3.135-1986 §8.9] It ends whether or not every change was undone
        // (RULES.md D19).
        self.transaction_ended(false);
        self.locators_ended(false);
        self.temporaries_ended(st, id);
        self.db.checkpoint_if_due(None);
        self.db.maintain_if_due_in(st);
        ended
    }
}

// Unit tests of a transaction rolled back beside checkpoints, through a
// crash (RULES.md R-TEST-1, R-TEST-7).
#[cfg(test)]
mod tests;
