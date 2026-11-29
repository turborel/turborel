//! \[DESIGN\] The server's time for a statement, which its completion
//! carries for a client granted `row-counts` (RULES.md D240). The clock
//! starts as a worker begins the statement's request. It stops as its
//! completion is ready, with the transaction it ends committed by then. A
//! cursor's time is summed over the Execute that opened it and each Fetch,
//! and told by the Fetch that completes it. A copy's is summed over each of
//! its requests and told by CopyEnd. Beside the whole, it tells how long
//! the request waited for a worker once read, and how long the statement
//! waited for locks. A lock adds to that only once it was waited for. A
//! client not granted `row-counts` has no clock read.

use std::mem;
use std::time::{Duration, Instant};

use turborel_protocol::capability::ROW_COUNTS;
use turborel_protocol::{Completed, Reply, Timing};

use super::{Counted, Held};

/// A statement's clock, with when a worker began it and the microseconds
/// its request waited for a worker before.
pub(super) struct Clock {
    began: Instant,
    queued: u64,
}

/// `d` in microseconds.
fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

impl Held {
    /// Notes that a request was read now, if its time will be told.
    pub(in crate::native) fn arrived(&mut self) {
        if self.granted.has(ROW_COUNTS) {
            self.arrived = Some(Instant::now());
        }
    }

    /// Starts a statement's clock, if its time will be told. The request's
    /// wait for a worker is its own if it is the request's first statement.
    pub(super) fn start(&mut self) {
        let arrived = self.arrived.take();
        self.clock = None;
        if !self.granted.has(ROW_COUNTS) {
            return;
        }
        let began = Instant::now();
        // A wait before it is not its own.
        self.session.canceller().served().take_lock_waits();
        let queued = arrived.map_or(0, |at| micros(began.saturating_duration_since(at)));
        self.clock = Some(Clock { began, queued });
    }

    /// The statement's time so far, with the lock waits since it started.
    /// It is none if its time is not told.
    pub(super) fn so_far(&mut self) -> Option<Timing> {
        let clock = self.clock.take()?;
        let locks = self.session.canceller().served().take_lock_waits();
        Some(Timing { total: micros(clock.began.elapsed()), queued: clock.queued, locks })
    }

    /// Keeps a request's time that ends with no completion, of a copy under
    /// way, for its CopyEnd's.
    pub(super) fn kept(&mut self) {
        if let Some(t) = self.so_far().filter(|_| self.copy.is_some()) {
            self.carried = self.carried.plus(t);
        }
    }

    /// `last`, of work `counted`, carrying the statement's time if it is a
    /// completion of a statement, a cursor's fetch or a copy, and the time
    /// is told. A cursor's fetch adds the time of its earlier requests, and
    /// a copy's end the copy's. A Close, a Deallocate or a request of a
    /// large object carries none.
    pub(super) fn timed(&mut self, last: Reply, counted: Counted) -> Reply {
        let earlier = mem::take(&mut self.carried);
        let Reply::Complete(c) = last else { return last };
        let carried = matches!(counted, Counted::Fetched | Counted::Copy);
        let counts = counted != Counted::Uncounted;
        let time = self.so_far().filter(|_| counts).map(|t| if carried { earlier.plus(t) } else { t });
        Reply::Complete(Completed { time, ..c })
    }
}
