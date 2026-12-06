//! \[DESIGN\] How long a transaction over ranges, or a move, waits on what
//! another holds (RULES.md D3924). A step that meets an intent still
//! pending, a range whose keys move, a push, or a lost answer of the
//! anchor tries again until the client's wait limit (`Ranges::waiting`)
//! has passed since it began to wait. The waits between its tries double
//! from `LEAST_PAUSE`, as a client's rounds of the hosts do (D3530), each
//! cut to the time the limit leaves, so the last try is made as the limit
//! ends.
//!
//! The doubling is the binary exponential backoff of Metcalfe and Boggs
//! (Ethernet, CACM 19(7), 1976), which Jacobson's congestion avoidance
//! (SIGCOMM 1988) carried to retransmission. A holder that ends soon is
//! met within about the time it took, and one that holds long is asked a
//! number of times that grows only as the logarithm of the wait, so
//! clients waiting on a hot key load its range little.

use std::time::{Duration, Instant};

use crate::failover::again::pause;

/// \[DESIGN\] The wait before the next try, after the wait `before`, with
/// `left` of the limit remaining: twice `before`, at least `LEAST_PAUSE`,
/// and at most `left`. None once nothing is left.
pub(super) fn next_pause(before: Duration, left: Duration) -> Option<Duration> {
    if left.is_zero() {
        return None;
    }
    Some(pause(before, Duration::ZERO).min(left))
}

/// \[DESIGN\] A wait on another's work, begun when it was made and ended
/// by `limit`.
pub(super) struct Patience {
    began: Instant,
    limit: Duration,
    before: Duration,
    /// Whether the one try past the limit after a step's progress was made.
    spent: bool,
}

impl Patience {
    /// A wait of `limit` at most, begun now.
    pub(super) fn new(limit: Duration) -> Patience {
        Patience { began: Instant::now(), limit, before: Duration::ZERO, spent: false }
    }

    /// What of the limit is left.
    fn left(&self) -> Duration {
        self.limit.saturating_sub(self.began.elapsed())
    }

    /// Whether the limit still leaves time, for a try made again at once,
    /// as after a push or a hop to a range not seen before.
    pub(super) fn within(&self) -> bool {
        !self.left().is_zero()
    }

    /// Whether a try made again at once after the step's own progress, as
    /// an intent it resolved, is made: while the limit leaves time, and
    /// once past it. The try that resolves an intent at the limit, as its
    /// record's deadline passes, frees the key, and only the next try reads
    /// it, so refusing that one would refuse every wait the default limit
    /// is derived to end.
    pub(super) fn progressed(&mut self) -> bool {
        if self.within() {
            return true;
        }
        !std::mem::replace(&mut self.spent, true)
    }

    /// Waits before the next try, as `next_pause` says. False, waiting
    /// none, once the limit has passed.
    pub(super) fn wait(&mut self) -> bool {
        let Some(pause) = next_pause(self.before, self.left()) else { return false };
        self.before = pause;
        std::thread::sleep(pause);
        true
    }

    /// The limit, as an error tells it.
    pub(super) fn limit(&self) -> Duration {
        self.limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3924. The waits of a step held by
    /// another double from 1 ms, 1, 2 and 4 ms, each cut to what the limit
    /// leaves, and none is made once nothing is left. A limit of zero ends
    /// a wait at once, with no sleep, and gives one try past it after the
    /// step's own progress.
    #[test]
    fn waits_double_from_a_millisecond_within_the_limit() {
        let millis = Duration::from_millis;
        let first = next_pause(Duration::ZERO, millis(100)).unwrap();
        let second = next_pause(first, millis(100)).unwrap();
        let third = next_pause(second, millis(100)).unwrap();
        assert_eq!((first, second, third), (millis(1), millis(2), millis(4)));
        assert_eq!(next_pause(millis(8), millis(3)), Some(millis(3)), "cut to what is left");
        assert_eq!(next_pause(millis(8), Duration::ZERO), None, "none past the limit");
        let mut none = Patience::new(Duration::ZERO);
        assert!(!none.within());
        assert!(!none.wait(), "a limit of zero waits none");
        assert_eq!(none.limit(), Duration::ZERO);
        assert!(none.progressed(), "one try past the limit after progress");
        assert!(!none.progressed(), "and only one");
    }
}
