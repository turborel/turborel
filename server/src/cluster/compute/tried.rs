//! \[EXTENSION\] A compute node's tries to serve again that failed in a
//! row (RULES.md D4282, D4283). Each failed try puts the next off, the
//! wait doubled from one tick at each failure and bounded by the node's
//! wait for the log, so a try that fails the same way every time is not
//! made every tick. The failures are counted and the last is kept, as
//! INFORMATION_SCHEMA.CLUSTER_RANGES shows them, and a failure is told
//! as an event only when it differs from the one before, so the log
//! shows a node that keeps failing once and not at every try. A try that
//! serves clears them.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use turborel::diagnostics::Event;
use turborel::error::SqlError;

use super::{Phase, Writer};

/// \[EXTENSION\] The failed tries in a row, and when the next is due.
#[derive(Default)]
pub(super) struct Tried(Mutex<Failures>);

/// The failed tries in a row.
#[derive(Default)]
struct Failures {
    /// How many failed since the node last served.
    count: u64,
    /// The last that failed.
    last: Option<SqlError>,
    /// The time on the node's clock before which no try is made.
    due: Duration,
}

impl Tried {
    /// Whether a try is due at `now` on the node's clock.
    pub(super) fn due(&self, now: Duration) -> bool {
        now >= self.0.lock().unwrap_or_else(PoisonError::into_inner).due
    }

    /// Whether a try has failed since the node last served, so the next
    /// joins the range from its newest checkpoint (RULES.md D4284).
    pub(super) fn failing(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).count > 0
    }

    /// Counts `failure`, a try that failed at `now`, and puts the next off
    /// by `backoff` of the count with `timing`, the node's tick and its wait
    /// for the log. Whether the failure is to be told, as it differs from
    /// the one before.
    pub(super) fn failed(&self, failure: &SqlError, now: Duration, timing: (Duration, Duration)) -> bool {
        let mut failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        failures.count = failures.count.saturating_add(1);
        failures.due = now.saturating_add(backoff(failures.count, timing));
        let told = failures.last.as_ref().is_none_or(|last| !alike(last, failure));
        failures.last = Some(failure.clone());
        told
    }

    /// The node serves, so none failed in a row and the next try is due
    /// at once.
    pub(super) fn served(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Failures::default();
    }

    /// How many failed in a row, and the last one's message.
    pub(super) fn shown(&self) -> (u64, Option<String>) {
        let failures = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (failures.count, failures.last.as_ref().map(|e| e.msg.clone()))
    }
}

impl Writer {
    /// A try to serve again failed with `failure`, so the node waits to
    /// try again, as the module says.
    pub(super) fn failed(&self, failure: SqlError) {
        self.entered(Phase::Waiting);
        let (clock, patience, tick) = &self.timing;
        if self.tried.failed(&failure, clock.now(), (*tick, *patience)) {
            self.db.tell(&Event::Failed(failure));
        }
    }
}

/// \[EXTENSION\] The wait before the next try once `count` tries failed in
/// a row, a node's tick and its wait for the log being `timing` (RULES.md
/// D4282). It is the tick, doubled at each failure past the first, and
/// never longer than the wait for the log.
pub(super) fn backoff(count: u64, (tick, log_wait): (Duration, Duration)) -> Duration {
    let doublings = u32::try_from(count.saturating_sub(1)).unwrap_or(u32::MAX);
    let factor = 1_u32.checked_shl(doublings).unwrap_or(u32::MAX);
    tick.saturating_mul(factor).min(log_wait.max(tick))
}

/// Whether `a` and `b` are the same failure but for the numbers they name,
/// such as a position or an epoch that moves from one try to the next.
fn alike(a: &SqlError, b: &SqlError) -> bool {
    let shape = |e: &SqlError| -> String {
        let mut shaped = String::with_capacity(e.msg.len());
        for c in e.msg.chars() {
            if !(c.is_ascii_digit() && shaped.ends_with('#')) {
                shaped.push(if c.is_ascii_digit() { '#' } else { c });
            }
        }
        shaped
    };
    a.code == b.code && shape(a) == shape(b)
}

/// The promotions a test refuses, and where each try's replay began
/// (RULES.md D4282 to D4284), by the address of the node writing, which
/// a test gives a node of its own.
#[cfg(test)]
pub(crate) mod refused {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use turborel::error::{Result, SqlError};

    /// Where a try's replay began, and the time on the node's clock it
    /// was to be promoted.
    pub(crate) type Began = (u64, Duration);

    /// The promotions still to refuse of a node, with their error, and
    /// where each of its tries began.
    type Refusals = (u64, SqlError, Vec<Began>);

    /// The refusals of each node, by its address.
    static REFUSED: Mutex<BTreeMap<String, Refusals>> = Mutex::new(BTreeMap::new());

    /// Refuses the next `times` promotions of the node at `address` with
    /// `error`.
    pub(crate) fn refuse(address: &str, times: u64, error: SqlError) {
        REFUSED.lock().unwrap().insert(address.to_owned(), (times, error, Vec::new()));
    }

    /// Where the tries of the node at `address` began, since a test first
    /// refused its promotions.
    pub(crate) fn began(address: &str) -> Vec<Began> {
        REFUSED.lock().unwrap().get(address).map(|(_, _, began)| began.clone()).unwrap_or_default()
    }

    /// Notes that a try of the node at `address` replayed from `from` and
    /// is to be promoted at `now`, and refuses the promotion if a test
    /// asked.
    pub(in crate::cluster) fn point(address: &str, (from, now): Began) -> Result<()> {
        let mut refused = REFUSED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((times, error, began)) = refused.get_mut(address) else { return Ok(()) };
        began.push((from, now));
        let Some(left) = times.checked_sub(1) else { return Ok(()) };
        *times = left;
        Err(error.clone())
    }

    impl super::super::ComputeNode {
        /// Has its next watch try to serve again, as after a try that
        /// failed.
        pub(crate) fn serve_again_next(&self) {
            self.writer.serving.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests;
