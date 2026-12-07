//! \[EXTENSION\] A range's bounds lock (RULES.md D3789). Each transaction
//! of a range enters it shared as it begins, before it takes its
//! snapshot, and leaves it as it ends, a prepared branch once it is
//! decided. A hand-off closes it to change the range's bounds: no
//! transaction begins while it is closed, and it is closed once none
//! holds it. So no transaction of the range reads or writes across a
//! change of its bounds, and every one that began before saw the keys it
//! wrote as the range's. A transaction a session of the range begins
//! waits while it is closed. A branch another range opens is refused at
//! once instead, so a distributed transaction that holds the gate of one
//! range waits on no other's, and two hand-offs closing two ranges' gates
//! cannot each wait for the other's branch.
//!
//! Entering costs an atomic add while the gate is open, so a range pays
//! no lock to begin a transaction.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::error::{Code, Result, SqlError};

/// \[EXTENSION\] A range's bounds lock.
#[derive(Default)]
pub struct Gate {
    /// The transactions holding it.
    holders: AtomicUsize,
    /// Whether a hand-off closes it, or holds it closed.
    closing: AtomicBool,
    /// Taken to wait on `changed`.
    turn: Mutex<()>,
    /// Told as the last holder leaves and as it opens.
    changed: Condvar,
}

/// \[EXTENSION\] A transaction's place in a gate, left as it is dropped.
pub struct Entered {
    gate: Arc<Gate>,
}

/// \[EXTENSION\] A gate closed, opened again as it is dropped.
pub struct Closed {
    gate: Arc<Gate>,
}

/// \[EXTENSION\] How a session's next transaction takes its place in its
/// range's bounds lock.
#[derive(Default)]
pub(crate) enum Bounded {
    /// It enters, waiting while the gate is closed, if the database spans
    /// ranges.
    #[default]
    Enter,
    /// It holds no place, as a hand-off's own sessions do, which run while
    /// the gate is closed.
    Exempt,
    /// It takes this place, entered already, as a branch another range
    /// opens does.
    Given(Entered),
}

impl Bounded {
    /// The place the next transaction takes in `gate`, none if it takes
    /// none. A place given is taken once.
    pub(crate) fn take(&mut self, gate: &Arc<Gate>, spans: bool) -> Option<Entered> {
        match std::mem::take(self) {
            Bounded::Enter => spans.then(|| gate.enter()),
            Bounded::Exempt => {
                *self = Bounded::Exempt;
                None
            }
            Bounded::Given(entered) => Some(entered),
        }
    }
}

/// \[DESIGN\] How often a wait on a gate looks at it again, should a
/// notice be missed between a look and the wait.
const LOOK: Duration = Duration::from_millis(10);

impl Gate {
    /// \[EXTENSION\] Enters it, waiting while it is closed, as a
    /// transaction of the range's own sessions begins.
    pub fn enter(self: &Arc<Self>) -> Entered {
        loop {
            if let Some(entered) = self.try_enter() {
                return entered;
            }
            self.wait_while(|| self.closing.load(Ordering::Acquire), None);
        }
    }

    /// \[EXTENSION\] Enters it, none if it is closed, as a branch another
    /// range opens begins.
    pub fn try_enter(self: &Arc<Self>) -> Option<Entered> {
        if self.closing.load(Ordering::Acquire) {
            return None;
        }
        self.holders.fetch_add(1, Ordering::AcqRel);
        // A close begun since sees this holder, or this sees it.
        if self.closing.load(Ordering::Acquire) {
            self.leave();
            return None;
        }
        Some(Entered { gate: Arc::clone(self) })
    }

    /// \[EXTENSION\] Closes it, once no transaction holds it and `idle`
    /// holds, waiting up to `wait`.
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if the wait ran out, or a hand-off holds it closed
    /// already; it is then as it was.
    pub fn close(self: &Arc<Self>, wait: Duration, idle: &dyn Fn() -> bool) -> Result<Closed> {
        if self.closing.swap(true, Ordering::AcqRel) {
            return Err(refused("another hand-off holds the range's bounds lock"));
        }
        let closed = Closed { gate: Arc::clone(self) };
        let deadline = Instant::now().checked_add(wait);
        self.wait_while(|| self.holders.load(Ordering::Acquire) > 0 || !idle(), deadline);
        if self.holders.load(Ordering::Acquire) > 0 || !idle() {
            return Err(refused("transactions of the range held its bounds lock past LOCKS.TIMEOUT_MS"));
        }
        Ok(closed)
    }

    /// \[EXTENSION\] Whether it is closed or closing.
    pub fn is_closed(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    /// Waits while `busy` holds, up to `deadline` if there is one.
    fn wait_while(&self, busy: impl Fn() -> bool, deadline: Option<Instant>) {
        let mut turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        while busy() {
            let now = Instant::now();
            let step = match deadline {
                Some(end) if end <= now => return,
                Some(end) => end.duration_since(now).min(LOOK),
                None => LOOK,
            };
            turn = self.changed.wait_timeout(turn, step).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Leaves it, telling a close waiting as the last holder leaves.
    fn leave(&self) {
        if self.holders.fetch_sub(1, Ordering::AcqRel) == 1 && self.closing.load(Ordering::Acquire) {
            self.tell();
        }
    }

    /// Tells every waiter it changed.
    fn tell(&self) {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.changed.notify_all();
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        self.gate.leave();
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        self.gate.closing.store(false, Ordering::Release);
        self.gate.tell();
    }
}

/// \[EXTENSION\] The refusal of a close, or of a branch begun while it
/// is closed: SQLCODE -911, which a statement may run again.
pub(crate) fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Conflict, format!("[EXTENSION] RULES.md D3789: {why}"))
}

// Unit tests of entering and closing a gate (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
