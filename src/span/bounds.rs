//! \[EXTENSION\] The keys a range of a spanning database holds (RULES.md
//! D3612, D3772). A range holds the keys of one interval of the keyspace
//! (`span/keys.rs`) and names the ranges next to it, below and above, so a
//! key it does not hold is sent toward the range that does. Its state
//! says whether it serves its keys or is giving them to or taking them
//! from its peer, as a split or a merge moves them.

use super::keys::Interval;

/// \[EXTENSION\] What a range is doing with its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It holds its keys.
    Serving,
    /// A split is giving it keys from its peer, and it holds none yet.
    Incoming,
    /// It is giving every key it holds to its peer.
    Merging,
    /// It gave every key it held to its peer, and holds none.
    Forwarded,
}

/// \[EXTENSION\] The bounds of one range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bounds {
    /// The range.
    pub range: u64,
    /// Its keys.
    pub keys: Interval,
    /// The range next below it, toward lower keys, 0 for none.
    pub below: u64,
    /// The range next above it, toward higher keys, 0 for none.
    pub above: u64,
    /// What it is doing.
    pub state: State,
    /// The range a split or a merge moves its keys from or to, 0 for none.
    pub peer: u64,
}

impl Bounds {
    /// \[EXTENSION\] Bounds of `range` serving `keys`, between `below` and
    /// `above`.
    pub fn serving(range: u64, keys: Interval, (below, above): (u64, u64)) -> Bounds {
        Bounds { range, keys, below, above, state: State::Serving, peer: 0 }
    }

    /// \[EXTENSION\] Whether the range holds `key` now: it serves, and its
    /// keys take it.
    pub fn holds(&self, key: &[u8]) -> bool {
        self.state == State::Serving && self.keys.holds(key)
    }

    /// \[EXTENSION\] The range toward `key`, which the range does not hold:
    /// its peer while keys move to or from it, else the range below it for
    /// a key below its least, else the one above. 0 if there is none that
    /// way.
    pub fn toward(&self, key: &[u8]) -> u64 {
        match self.state {
            State::Incoming | State::Merging | State::Forwarded => self.peer,
            State::Serving if key < self.keys.low.as_slice() => self.below,
            State::Serving => self.above,
        }
    }
}
