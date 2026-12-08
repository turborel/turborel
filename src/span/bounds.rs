//! \[EXTENSION\] The keys a range of a spanning database holds (RULES.md
//! D3612, D3772). A range holds the keys of one interval of the keyspace
//! (`span/keys.rs`) and names the ranges next to it, below and above, so a
//! key it does not hold is sent toward the range that does. Its state
//! says whether it serves its keys or is giving them to or taking them
//! from its peer, as a hand-off moves them (RULES.md D3789). A range's
//! bounds are its own, logged as a record of their own and kept by its
//! checkpoints, so they outlast a crash (RULES.md D4190).
//!
//! ```text
//! bounds:  range u64 | state u8 (1 serving, 2 incoming, 3 merging,
//!          4 forwarded) | keys | below u64 | above u64 | peer u64 |
//!          handing u8, 1 then the keys handed, or 0 for none
//! keys:    the least, bytes | the one past the last, u8 1 then its
//!          bytes, or 0 for none
//! ```

use super::keys::Interval;
use crate::bytes::{Put, Reader};
use crate::error::Result;

/// \[EXTENSION\] What a range is doing with its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It holds its keys.
    Serving,
    /// It was made for a split and holds no key yet: its peer hands it
    /// its first (RULES.md D3790).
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
    /// The range a hand-off moves its keys from or to, 0 for none.
    pub peer: u64,
    /// The keys a hand-off gave up that its peer has not yet been seen
    /// to take, none once it has (RULES.md D3789).
    pub handing: Option<Interval>,
}

impl Bounds {
    /// \[EXTENSION\] Bounds of `range` serving `keys`, between `below` and
    /// `above`.
    pub fn serving(range: u64, keys: Interval, (below, above): (u64, u64)) -> Bounds {
        Bounds { range, keys, below, above, state: State::Serving, peer: 0, handing: None }
    }

    /// \[EXTENSION\] Whether the range holds `key` now: it serves, and its
    /// keys take it.
    pub fn holds(&self, key: &[u8]) -> bool {
        self.state == State::Serving && self.keys.holds(key)
    }

    /// \[EXTENSION\] The range toward `key`, which the range does not hold:
    /// its peer for a key it hands off, or for any while keys move to or
    /// from it whole, else the range below it for a key below its least,
    /// else the one above. 0 if there is none that way.
    pub fn toward(&self, key: &[u8]) -> u64 {
        if self.peer != 0 && self.handing.as_ref().is_some_and(|keys| keys.holds(key)) {
            return self.peer;
        }
        match self.state {
            State::Incoming | State::Merging | State::Forwarded => self.peer,
            State::Serving if key < self.keys.low.as_slice() => self.below,
            State::Serving => self.above,
        }
    }

    /// \[EXTENSION\] Its bytes, as the module's documentation lays them
    /// out.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.put(&mut out);
        out
    }

    /// \[EXTENSION\] Writes it to `out`.
    pub fn put(&self, out: &mut Vec<u8>) {
        out.put_u64(self.range);
        out.put_u8(match self.state {
            State::Serving => 1,
            State::Incoming => 2,
            State::Merging => 3,
            State::Forwarded => 4,
        });
        put_keys(out, &self.keys);
        out.put_u64(self.below);
        out.put_u64(self.above);
        out.put_u64(self.peer);
        match &self.handing {
            Some(keys) => {
                out.put_u8(1);
                put_keys(out, keys);
            }
            None => out.put_u8(0),
        }
    }

    /// \[EXTENSION\] The bounds `put` wrote.
    ///
    /// # Errors
    ///
    /// The reader's, if they are malformed.
    pub fn get(r: &mut Reader<'_>) -> Result<Bounds> {
        let range = r.u64()?;
        let state = match r.u8()? {
            1 => State::Serving,
            2 => State::Incoming,
            3 => State::Merging,
            4 => State::Forwarded,
            other => return Err(r.corrupt(&format!("no state of a range's bounds is {other}"))),
        };
        let held = keys(r)?;
        let (below, above, peer) = (r.u64()?, r.u64()?, r.u64()?);
        let handing = match r.u8()? {
            0 => None,
            1 => Some(keys(r)?),
            other => return Err(r.corrupt(&format!("keys handed are marked {other}"))),
        };
        Ok(Bounds { range, keys: held, below, above, state, peer, handing })
    }
}

/// \[EXTENSION\] Writes the interval `keys`.
pub(crate) fn put_keys(out: &mut Vec<u8>, keys: &Interval) {
    out.put_bytes(&keys.low);
    match &keys.high {
        Some(high) => {
            out.put_u8(1);
            out.put_bytes(high);
        }
        None => out.put_u8(0),
    }
}

/// \[EXTENSION\] The interval `put_keys` wrote.
///
/// # Errors
///
/// The reader's, if it is malformed.
pub(crate) fn keys(r: &mut Reader<'_>) -> Result<Interval> {
    let low = r.bytes()?.to_vec();
    let high = match r.u8()? {
        0 => None,
        1 => Some(r.bytes()?.to_vec()),
        other => return Err(r.corrupt(&format!("a key past the last is marked {other}"))),
    };
    Ok(Interval { low, high })
}
