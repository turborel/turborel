//! \[EXTENSION\] Which range a step goes to (RULES.md D3612, D3613). A
//! client keeps what it has learned of the ranges' bounds, each range's
//! lowest key and the key past its last, and of the ranges a merge
//! forwarded. A key is sent to the range whose bounds it learned take it,
//! else where the client's `Route` says. A range that does not hold the
//! key says which range is toward it, and what it holds, so the client
//! learns and goes there, as many hops as `HOPS` at most. A range keys are
//! moving to or from holds the step back, and the client asks again a
//! moment later, for `MOVING_WAIT` at most. A record of a transaction
//! goes to its anchor, or to the range a merge forwarded the anchor to.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::ops::Bound;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

use turborel::error::{Code, SqlError, SqlState};

use super::bounds::{Away, Held, Placed};
use super::{RangeError, Ranges, Result};
use crate::connection::Connection;

/// \[DESIGN\] The most ranges a step is sent on to before it fails. A step
/// goes from a range toward its key at each hop, so it reaches the key's
/// range in as many hops as there are ranges between, and a client that
/// learned the bounds goes there at once.
const HOPS: u32 = 64;
/// \[DESIGN\] How long a step held back by a range its keys move to or
/// from is asked again, before it fails as a conflict to be run again.
/// A move holds a key back for the copy of one batch of rows and its
/// commit.
const MOVING_WAIT: Duration = Duration::from_secs(10);
/// \[DESIGN\] The pause before a step held back is asked again.
const MOVING_PAUSE: Duration = Duration::from_millis(5);

/// What a client has learned of the ranges.
#[derive(Default)]
pub(super) struct Learned {
    /// Each range's keys, by its lowest key: the range, and the key past
    /// its last.
    by_low: BTreeMap<String, (u64, Option<String>)>,
    /// The ranges a merge forwarded, each to the range that took its keys.
    forwards: BTreeMap<u64, u64>,
}

/// Whether the keys from `a` up to `a_high` meet those from `b` up to
/// `b_high`, a missing end taking every key past its start.
fn overlap((a, a_high): (&str, Option<&str>), (b, b_high): (&str, Option<&str>)) -> bool {
    b_high.is_none_or(|high| a < high) && a_high.is_none_or(|high| b < high)
}

impl Learned {
    /// Notes that `range` holds `held`, what it was thought to hold and
    /// what others were thought to hold of those keys forgotten.
    fn hold(&mut self, range: u64, (low, high): Held) {
        let new = (low.as_str(), high.as_deref());
        self.by_low.retain(|start, (r, end)| *r != range && !overlap((start.as_str(), end.as_deref()), new));
        self.forwards.remove(&range);
        self.by_low.insert(low, (range, high));
    }

    /// The range learned to hold `key`, if any.
    fn holder(&self, key: &str) -> Option<u64> {
        let (_, (range, high)) = self.by_low.range::<str, _>((Bound::Unbounded, Bound::Included(key))).next_back()?;
        high.as_deref().is_none_or(|high| key < high).then_some(*range)
    }

    /// The range `range`'s records went to, following each forward
    /// learned, at most `HOPS`.
    fn anchor(&self, range: u64) -> u64 {
        let mut at = range;
        for _ in 0..HOPS {
            match self.forwards.get(&at) {
                Some(next) => at = *next,
                None => return at,
            }
        }
        at
    }
}

/// The error of a key whose range was not found in `HOPS` hops (SQLSTATE
/// 08T03).
fn no_way(what: &str) -> RangeError {
    let e = SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3613: no range holds {what} after {HOPS} hops"))
        .with_state(SqlState::RANGE_ELSEWHERE);
    RangeError::Failed(crate::Failure::from(&e))
}

/// The error of a step held back past `MOVING_WAIT`, to be run again.
fn still_moving(range: u64) -> RangeError {
    RangeError::Conflict(format!("[EXTENSION] RULES.md D3616: keys moved to or from range {range} for longer than {MOVING_WAIT:?}"))
}

/// How a step held back waits: when it began to, if it has been.
struct Patience(Option<Instant>);

impl Patience {
    /// Waits a moment before the step is asked again of `range`, or fails
    /// once it has waited `MOVING_WAIT`.
    fn wait(&mut self, range: u64) -> Result<()> {
        let began = *self.0.get_or_insert_with(Instant::now);
        if began.elapsed() > MOVING_WAIT {
            return Err(still_moving(range));
        }
        std::thread::sleep(MOVING_PAUSE);
        Ok(())
    }
}

impl Ranges {
    /// The range a step on `key` goes to first.
    pub(super) fn route_of(&self, key: &str) -> u64 {
        let learned = self.learned.lock().unwrap_or_else(PoisonError::into_inner).holder(key);
        learned.unwrap_or_else(|| (self.route)(key))
    }

    /// Notes that `range` holds `held`, if given.
    pub(super) fn learn(&self, range: u64, held: Option<Held>) {
        if let Some(held) = held {
            self.learned.lock().unwrap_or_else(PoisonError::into_inner).hold(range, held);
        }
    }

    /// The range `anchor`'s records are on, as far as the client knows.
    fn anchor_of(&self, anchor: u64) -> u64 {
        self.learned.lock().unwrap_or_else(PoisonError::into_inner).anchor(anchor)
    }

    /// Runs `step` on the range that holds `key`, as the module's
    /// documentation tells. The range it ran on, and its outcome.
    ///
    /// # Errors
    ///
    /// As `step`'s; SQLSTATE 08T03 past `HOPS`; a conflict held back past
    /// `MOVING_WAIT`.
    pub(super) fn on_key<T>(&self, key: &str, mut step: impl FnMut(&mut Connection<TcpStream>) -> Result<Placed<T>>) -> Result<(u64, T)> {
        let (mut range, mut patience) = (self.route_of(key), Patience(None));
        let mut hops = 0_u32;
        loop {
            match self.on(range, &mut step)? {
                Placed::Here(done, held) => {
                    self.learn(range, held);
                    return Ok((range, done));
                }
                Placed::Away(Away::Moved(next, held)) => {
                    self.learn(range, held);
                    hops = hops.saturating_add(1);
                    if hops > HOPS {
                        return Err(no_way(&format!("the key {key}")));
                    }
                    range = next;
                }
                Placed::Away(Away::Moving) => patience.wait(range)?,
            }
        }
    }

    /// Runs `step` on the range that keeps the records of transactions
    /// anchored on `anchor`, as the module's documentation tells. The range
    /// it ran on, and its outcome.
    ///
    /// # Errors
    ///
    /// As `on_key`'s.
    pub(super) fn on_record<T>(
        &self,
        anchor: u64,
        mut step: impl FnMut(&mut Connection<TcpStream>) -> Result<Placed<T>>,
    ) -> Result<(u64, T)> {
        let (mut range, mut patience) = (self.anchor_of(anchor), Patience(None));
        let mut hops = 0_u32;
        loop {
            match self.on(range, &mut step)? {
                Placed::Here(done, _) => return Ok((range, done)),
                Placed::Away(Away::Moved(next, _)) => {
                    self.learned.lock().unwrap_or_else(PoisonError::into_inner).forwards.insert(range, next);
                    hops = hops.saturating_add(1);
                    if hops > HOPS {
                        return Err(no_way(&format!("the records of range {anchor}")));
                    }
                    range = next;
                }
                Placed::Away(Away::Moving) => patience.wait(range)?,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3613. What a client learns of the
    /// ranges' bounds sends a key to the range learned to hold it, and
    /// none past the last key a range holds. Learning a range's new bounds
    /// forgets what it and others were thought to hold of them. A record's
    /// anchor follows each forward learned, and a range learned to hold
    /// keys again is forwarded no more.
    #[test]
    fn a_client_routes_by_what_it_learned() {
        let mut learned = Learned::default();
        learned.hold(1, (String::new(), None));
        assert_eq!(learned.holder("anything"), Some(1));
        learned.hold(1, (String::new(), Some("m".into())));
        learned.hold(2, ("m".into(), None));
        assert_eq!((learned.holder("l"), learned.holder("m"), learned.holder("z")), (Some(1), Some(2), Some(2)));
        learned.hold(3, ("p".into(), None));
        assert_eq!((learned.holder("m"), learned.holder("q")), (None, Some(3)), "range 2's old bounds forgotten");
        learned.forwards.insert(3, 1);
        learned.forwards.insert(1, 4);
        assert_eq!(learned.anchor(3), 4);
        learned.hold(1, ("a".into(), Some("b".into())));
        assert_eq!(learned.anchor(3), 1, "range 1 holds keys again");
        assert!(overlap(("a", Some("c")), ("b", None)));
        assert!(!overlap(("a", Some("b")), ("b", None)), "a range's end is the next one's start");
    }
}
