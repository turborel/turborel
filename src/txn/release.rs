//! A transaction's end, as its locks see it. What it holds is released,
//! and those waiting for it are woken.
//!
//! \[DESIGN\] This is also its end when it is dropped without one
//! (RULES.md D1259). A commit or a rollback clears `open` as it releases.
//! One dropped still open would leave its versions in the engines with its
//! locks gone, no engine told and no end record. So the drop ends it. If
//! it joined an engine it is rolled back under the gate, as
//! `State::rollback` rolls one back. If that cannot be done, the tables it
//! holds are marked damaged and the database stops taking changes. That is
//! so while a panic unwinds, with its state's lock poisoned, with its
//! commit under way, or with a change that cannot be undone.
//!
//! The rollback takes the gate, the transaction's own state, its engines
//! and the log. So it must run where the thread holds none of them but the
//! gate, which its holder takes again without waiting (`sync::Gate`).
//! RULES.md D1259 names the three places the last reference to an open
//! transaction that joined an engine is dropped, each in no engine. They
//! are a session's drop (`Session::end_unentered`), a call whose end
//! returned early with nothing undone (`Session::rollback_in`,
//! `Session::commit_in`), and a function that begins a transaction of its
//! own (`db/assertions.rs`).

use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;

use super::Txn;
use crate::error::{Code, Result, SqlError};
use crate::memory::Undoing;
use crate::sync::lock_builtin;

/// What a transaction dropped still open left to end.
enum Left {
    /// It joined no engine and holds no undo, as one that only holds locks.
    Nothing,
    /// Changes or reads in the engines it joined.
    Joined,
    /// Undo entries and no participant, because its commit took them.
    Committing,
}

/// The failure that stops the database when a transaction dropped before
/// its end could not be rolled back, for the reason `why`.
fn unended(why: &str) -> SqlError {
    let told = format!("[DESIGN] a transaction dropped before its end could not be rolled back, so the tables it held are damaged: {why}");
    SqlError::new(Code::Damaged, told)
}

impl Drop for Txn {
    fn drop(&mut self) {
        // One retired told its end already (`txn/reuse.rs`).
        if !self.retired {
            self.unregister();
        }
    }
}

impl Txn {
    /// Ends it as its drop does, if it is still open, and takes it out of
    /// every registry it entered as it began.
    pub(super) fn unregister(&self) {
        self.abandon();
        // Only one whose records were written before its end has a first
        // record to forget.
        if self.forget_held() {
            lock_builtin(&self.origin.shared.firsts).remove(&self.id);
        }
        self.origin.shared.stops.remove(self.id);
        self.origin.shared.clock.dropped(self.id);
    }

    /// \[DESIGN\] RULES.md D1259. Ends it if it is still open, as its drop
    /// does, and releases what it holds. This is for a session dropped with
    /// no call to enter, which ends its transaction while others may still
    /// hold it. One that has ended is left as it is.
    pub(crate) fn abandon(&self) {
        if self.open.load(Ordering::Acquire) {
            self.end_dropped();
        }
        self.release();
    }

    /// What it left to end, dropped still open. Its state is read whether
    /// or not its lock is poisoned.
    fn left(&self) -> Left {
        let st = lock_builtin(&self.state);
        match (st.joined.is_empty(), st.undo.is_empty()) {
            (true, true) => Left::Nothing,
            (true, false) => Left::Committing,
            (false, true) | (false, false) => Left::Joined,
        }
    }

    /// Ends it, dropped still open, as the module's documentation says. Its
    /// locks are released after.
    fn end_dropped(&self) {
        let ended = match self.left() {
            Left::Nothing => return,
            Left::Committing => Err(unended("its commit was under way")),
            Left::Joined => self.rolled_back_dropped(),
        };
        if let Err(e) = ended {
            for table in &lock_builtin(&self.state).held {
                table.damaged(true);
            }
            self.origin.shared.stop_changes(&e);
        }
    }

    /// Rolls it back, dropped still open, unless that cannot be trusted. It
    /// cannot while a panic unwinds, when a second panic would end the
    /// process. Nor can it with its state's lock poisoned, its bookkeeping
    /// left half changed. A panic of the rollback itself is caught.
    ///
    /// # Errors
    ///
    /// SQLCODE -914 if it was not rolled back whole.
    fn rolled_back_dropped(&self) -> Result<()> {
        if std::thread::panicking() || self.state.is_poisoned() {
            return Err(unended("a panic left it"));
        }
        // Never refused by the memory budget (RULES.md D38).
        let _undoing = Undoing::begin();
        match catch_unwind(AssertUnwindSafe(|| self.undo_whole())) {
            Ok(Ok((failures, _))) => failures.first().map_or(Ok(()), |f| Err(unended(&f.error.described()))),
            Ok(Err(e)) => Err(unended(&e.described())),
            Err(_) => Err(unended("its rollback panicked")),
        }
    }

    /// Releases every table lock it holds and wakes the transactions waiting
    /// for them, and forgets its snapshot. Called when it ends, and again
    /// when it is dropped, which finds nothing left to release.
    pub(super) fn release(&self) {
        // What it holds, taken under its lock once.
        // [EXTENSION] RULES.md D3789. Its place in its range's bounds lock
        // is let go with its locks, a prepared branch's once it is decided.
        let (escrowed, held, pinned, bounded) = {
            let mut st = lock_builtin(&self.state);
            (mem::take(&mut st.escrowed), mem::take(&mut st.held), mem::take(&mut st.pinned), st.bounded.take())
        };
        drop(bounded);
        // [DESIGN] RULES.md D452. Its increments reserved end with it,
        // before the writers waiting for them go on.
        for escrow in escrowed {
            escrow.end(self.id);
        }
        for table in held {
            table.release(self.id);
        }
        // [DESIGN] RULES.md D442. The waiters for its rows go on, in turn.
        // Only its first release finds it open and in the ends, so the
        // release its drop makes again looks for no end (RULES.md D3714).
        if !self.open.load(Ordering::Acquire) {
            return;
        }
        self.origin.shared.ends.end(self.id);
        if self.open.swap(false, Ordering::AcqRel) {
            self.origin.shared.clock.end(self.id, self.snapshot());
            for at in pinned {
                self.origin.shared.clock.end(self.id, at);
            }
        }
    }
}
