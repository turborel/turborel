//! \[EXTENSION\] Which range a step goes to (RULES.md D3612, D3613). A
//! client keeps what it has learned of the ranges' bounds, each range's
//! lowest key and the key past its last, and of the ranges a merge
//! forwarded. A key is sent to the range whose bounds it learned take it,
//! else where the client's `Route` says. A range that does not hold the
//! key says which range is toward it, and what it holds, so the client
//! learns and goes there. A hop to a range the step has not been sent to
//! is made at once. A hop back to one it has, as bounds changed under
//! it, and a range keys are moving to or from, which holds the step back,
//! are asked again after the doubling waits of `patience.rs`. Each ends
//! once the client's wait limit has passed (RULES.md D3924). A step let
//! through after a hold forgets the ranges it met, as the move that held
//! it changed their bounds, so the hop out of a merge back to the range
//! it came from goes on at once. A record of a transaction goes to its
//! anchor, or to the range a merge forwarded the anchor to.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::PoisonError;

use turborel::error::{Code, SqlError, SqlState};

use super::bounds::{Away, Held, Placed};
use super::patience::Patience;
use super::{RangeError, Ranges, Result};
use crate::agent::Connected;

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
    /// learned up to a range forwarded nowhere, or one met before, as
    /// forwards learned at different times may name each other in a ring.
    fn anchor(&self, range: u64) -> u64 {
        let (mut at, mut met) = (range, BTreeSet::new());
        while met.insert(at) {
            match self.forwards.get(&at) {
                Some(next) => at = *next,
                None => return at,
            }
        }
        at
    }
}

/// The error of a key whose range was not found within the wait limit,
/// the ranges sending it back and forth (SQLSTATE 08T03).
fn no_way(what: &str, patience: &Patience) -> RangeError {
    let wait = patience.limit();
    let e = SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3613: no range held {what} within {wait:?}"))
        .with_state(SqlState::RANGE_ELSEWHERE);
    RangeError::Failed(crate::Failure::from(&e))
}

/// The error of a step held back past the wait limit, to be run again.
fn still_moving(range: u64, patience: &Patience) -> RangeError {
    let wait = patience.limit();
    RangeError::Conflict(format!("[EXTENSION] RULES.md D3616: keys moved to or from range {range} for longer than {wait:?}"))
}

/// How a step finds its range: the ranges it was sent to, and its wait.
struct Hops {
    met: BTreeSet<u64>,
    patience: Patience,
}

impl Hops {
    /// A step's hops, its wait limit `limit`.
    fn new(limit: std::time::Duration) -> Hops {
        Hops { met: BTreeSet::new(), patience: Patience::new(limit) }
    }

    /// Goes on to `next`: at once if the step was never sent there, as
    /// each such hop brings it a range nearer its key, and a cluster has
    /// so many ranges; else after a wait, as the bounds changed under it.
    /// Whether it goes on, which a hop back does only while the wait limit
    /// leaves time.
    fn hop(&mut self, next: u64) -> bool {
        self.met.insert(next) || self.patience.wait()
    }

    /// Waits before `range`, which holds the step back, is asked again.
    /// The ranges met before are forgotten, as the move holding the step
    /// changes their bounds, and the hop it then makes follows the move's
    /// progress. A merge sends a step held at the range merged away back
    /// to the range below, often the one it came from, and that hop goes
    /// on even when the hold took the whole limit.
    ///
    /// # Errors
    ///
    /// A conflict once the wait limit has passed.
    fn held(&mut self, range: u64) -> Result<()> {
        if !self.patience.wait() {
            return Err(still_moving(range, &self.patience));
        }
        self.met.clear();
        self.met.insert(range);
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
    /// As `step`'s; SQLSTATE 08T03 if no range holds the key within the
    /// wait limit; a conflict held back past it.
    pub(super) fn on_key<T>(&self, key: &str, mut step: impl FnMut(&mut Connected) -> Result<Placed<T>>) -> Result<(u64, T)> {
        let (mut range, mut hops) = (self.route_of(key), Hops::new(self.wait));
        hops.met.insert(range);
        loop {
            match self.on(range, &mut step)? {
                Placed::Here(done, held) => {
                    self.learn(range, held);
                    return Ok((range, done));
                }
                Placed::Away(Away::Moved(next, held)) => {
                    self.learn(range, held);
                    if !hops.hop(next) {
                        return Err(no_way(&format!("the key {key}"), &hops.patience));
                    }
                    range = next;
                }
                Placed::Away(Away::Moving) => hops.held(range)?,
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
    pub(super) fn on_record<T>(&self, anchor: u64, mut step: impl FnMut(&mut Connected) -> Result<Placed<T>>) -> Result<(u64, T)> {
        let (mut range, mut hops) = (self.anchor_of(anchor), Hops::new(self.wait));
        hops.met.insert(range);
        loop {
            match self.on(range, &mut step)? {
                Placed::Here(done, _) => return Ok((range, done)),
                Placed::Away(Away::Moved(next, _)) => {
                    self.learned.lock().unwrap_or_else(PoisonError::into_inner).forwards.insert(range, next);
                    if !hops.hop(next) {
                        return Err(no_way(&format!("the records of range {anchor}"), &hops.patience));
                    }
                    range = next;
                }
                Placed::Away(Away::Moving) => hops.held(range)?,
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
    /// anchor follows each forward learned, forwards in a ring ending
    /// where they began, and a range learned to hold keys again is
    /// forwarded no more.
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
        learned.forwards.insert(4, 3);
        assert_eq!(learned.anchor(3), 3, "forwards in a ring end where they began");
        learned.forwards.remove(&4);
        learned.hold(1, ("a".into(), Some("b".into())));
        assert_eq!(learned.anchor(3), 1, "range 1 holds keys again");
        assert!(overlap(("a", Some("c")), ("b", None)));
        assert!(!overlap(("a", Some("b")), ("b", None)), "a range's end is the next one's start");
    }

    /// Verifies: [EXTENSION] RULES.md D3924. A step goes on at once to each
    /// range it was not sent to before, whatever its wait limit, and goes
    /// back to one it was sent to only while the limit leaves time. A step
    /// held back by a move is refused as a conflict once the limit has
    /// passed, and waits while it has not. A step let through after a hold
    /// goes on at once to a range it met before the hold, as a step held
    /// by a merge is sent back to the range it came from, even with no
    /// time left, and to the range that held it only within the limit.
    #[test]
    fn hops_back_and_steps_held_back_wait_within_the_limit() {
        let mut none = Hops::new(std::time::Duration::ZERO);
        none.met.insert(1);
        assert!(none.hop(2) && none.hop(3), "new ranges at once");
        assert!(!none.hop(2), "a hop back past the limit");
        assert!(matches!(none.held(3), Err(RangeError::Conflict(_))));
        let mut some = Hops::new(std::time::Duration::from_secs(60));
        some.met.insert(1);
        assert!(some.hop(1), "a hop back within the limit, after a wait");
        assert!(some.held(1).is_ok());
        let mut merged = Hops::new(std::time::Duration::from_secs(60));
        merged.met.insert(1);
        assert!(merged.hop(2) && merged.held(2).is_ok(), "held at range 2 as it merges into range 1");
        merged.patience = Patience::new(std::time::Duration::ZERO);
        assert!(merged.hop(1), "range 1, met before the hold, at once past the limit");
        assert!(!merged.hop(2), "range 2, met since, only within the limit");
    }
}
