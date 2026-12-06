//! \[EXTENSION\] What a node has learned of which range holds which keys
//! (RULES.md D3772). It is a hint, as the ranges client's was (RULES.md
//! D3613): each range checks a step against its own bounds and answers one
//! on a key it does not hold with the range toward the key and the bounds
//! it holds, which the node learns, so a map out of date costs a hop and
//! never a wrong row. A range merged away is forwarded to the range that
//! took its keys, which a record anchored there is sent to (RULES.md
//! D3617).
//!
//! A read is cut into pieces, each the part of its keys one range is
//! known to hold, and a part no range is known to hold is a piece of no
//! range, which the node asks a range about first.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ops::Bound;

use super::keys::Interval;

/// \[DESIGN\] The most forwards followed from one range. A range is
/// forwarded once, when it is merged away, to a range that may itself be
/// merged later, so a chain is as long as the merges into one range since
/// the node last learned; past this many the map is taken to be wrong and
/// the range is asked.
pub const FORWARDS: usize = 64;

/// \[EXTENSION\] A part of a read's keys, and the range known to hold
/// them, none if no range is known to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// The range, if known.
    pub range: Option<u64>,
    /// The keys.
    pub keys: Interval,
}

/// \[EXTENSION\] What a node has learned of the ranges' bounds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeMap {
    /// Each range's keys, by its least key: the range, and the key past
    /// its last.
    by_low: BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
    /// The ranges merged away, each to the range that took its keys.
    forwards: BTreeMap<u64, u64>,
}

impl RangeMap {
    /// \[EXTENSION\] Notes that `range` holds `keys`: what it was thought
    /// to hold, what others were thought to hold of those keys, and a
    /// forward of it are forgotten.
    pub fn hold(&mut self, range: u64, keys: Interval) {
        self.by_low.retain(|low, (r, high)| *r != range && !keys.overlaps(&Interval { low: low.clone(), high: high.clone() }));
        self.forwards.remove(&range);
        if !keys.is_empty() {
            self.by_low.insert(keys.low, (range, keys.high));
        }
    }

    /// \[EXTENSION\] Notes that `range` was merged away into `into`, so it
    /// holds no key.
    pub fn forward(&mut self, range: u64, into: u64) {
        self.by_low.retain(|_, (r, _)| *r != range);
        self.forwards.insert(range, into);
    }

    /// \[EXTENSION\] Forgets what `range` was thought to hold, as after it
    /// said it does not hold a key it was sent.
    pub fn forget(&mut self, range: u64) {
        self.by_low.retain(|_, (r, _)| *r != range);
    }

    /// \[EXTENSION\] The range a step of `range` goes to: `range` itself,
    /// or the range a chain of forwards ends at. None if the chain is
    /// longer than `FORWARDS` or comes round to a range again, so the map
    /// is wrong.
    pub fn forwarded(&self, range: u64) -> Option<u64> {
        let mut at = range;
        for _ in 0..=FORWARDS {
            let Some(&next) = self.forwards.get(&at) else { return Some(at) };
            if next == range {
                return None;
            }
            at = next;
        }
        None
    }

    /// \[EXTENSION\] The range known to hold `key`, if any.
    pub fn range_of(&self, key: &[u8]) -> Option<u64> {
        let (_, (range, high)) = self.by_low.range::<[u8], _>((Bound::Unbounded, Bound::Included(key))).next_back()?;
        high.as_deref().is_none_or(|high| key < high).then_some(*range)
    }

    /// \[EXTENSION\] The range known nearest below `key`, all of whose
    /// keys are below it, if any.
    pub fn below(&self, key: &[u8]) -> Option<u64> {
        let mut known = self.by_low.range::<[u8], _>((Bound::Unbounded, Bound::Included(key))).rev();
        known.find(|(_, (_, high))| high.as_deref().is_some_and(|high| high <= key)).map(|(_, (range, _))| *range)
    }

    /// \[EXTENSION\] The range known nearest above the keys below `high`,
    /// whose least key is `high` or past it, if any.
    pub fn above(&self, high: &[u8]) -> Option<u64> {
        self.by_low.range::<[u8], _>((Bound::Included(high), Bound::Unbounded)).next().map(|(_, (range, _))| *range)
    }

    /// \[EXTENSION\] Each range known, and the keys it is known to hold,
    /// in the order of their keys.
    pub fn ranges(&self) -> impl Iterator<Item = (u64, Interval)> + '_ {
        self.by_low.iter().map(|(low, (range, high))| (*range, Interval { low: low.clone(), high: high.clone() }))
    }

    /// \[EXTENSION\] The keys `range` is known to hold, if any.
    pub fn bounds_of(&self, range: u64) -> Option<Interval> {
        self.by_low.iter().find(|(_, (r, _))| *r == range).map(|(low, (_, high))| Interval { low: low.clone(), high: high.clone() })
    }

    /// \[EXTENSION\] `keys` cut into pieces in the order of their keys,
    /// each the part one range is known to hold, or a part no range is
    /// known to hold. Empty if `keys` is.
    pub fn pieces(&self, keys: &Interval) -> Vec<Piece> {
        let mut pieces = Vec::new();
        if keys.is_empty() {
            return pieces;
        }
        let mut at = keys.low.clone();
        loop {
            let rest = Interval { low: at.clone(), high: keys.high.clone() };
            let (range, end) = self.next_after(&at);
            let piece = rest.meet(&Interval { low: at.clone(), high: end.clone() });
            if !piece.is_empty() {
                pieces.push(Piece { range, keys: piece.clone() });
            }
            if !piece.ends_before(keys.high.as_deref()) {
                return pieces;
            }
            match piece.high {
                Some(next) => at = next,
                None => return pieces,
            }
        }
    }

    /// The range known to hold `key` and the key past what it holds, or
    /// none and the least key past `key` a range is known to hold, or none
    /// and no end if no range holds a key past it.
    fn next_after(&self, key: &[u8]) -> (Option<u64>, Option<Vec<u8>>) {
        if let Some(range) = self.range_of(key) {
            let high = self.by_low.values().find(|(r, _)| *r == range).and_then(|(_, high)| high.clone());
            return (Some(range), high);
        }
        let next = self.by_low.range::<[u8], _>((Bound::Excluded(key), Bound::Unbounded)).next().map(|(low, _)| low.clone());
        (None, next)
    }
}
