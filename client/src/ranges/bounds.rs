//! \[EXTENSION\] The keys a range holds (RULES.md D3612, D3613). A range
//! keeps them in the table BOUNDS of the client's schema, in one row. A
//! range with no row holds what the client's `Route` says, as before
//! ranges had bounds. A range with one holds the keys from LO up to HI,
//! none past it if HI is null, compared as Rust compares strings, by
//! their bytes, never by SQL's collation, so a client and a move agree on
//! every key.
//!
//! STATE says what the range is doing. S, serving, holds its keys. I,
//! incoming, is being given keys by a split from PEER and holds none yet.
//! M, merging, is giving all it holds to PEER, the range below it. F,
//! forwarded, gave all it held to PEER and holds nothing. BELOW and ABOVE
//! name the ranges next to it, toward lower and higher keys, or 0 for
//! none, so a step on a key the range does not hold is told the way
//! toward the range that does.
//!
//! ```sql
//! CREATE TABLE BOUNDS (ID INTEGER PRIMARY KEY, STATE CHAR(1) NOT NULL,
//!   LO VARCHAR(1000) NOT NULL, HI VARCHAR(1000), BELOW BIGINT NOT NULL,
//!   ABOVE BIGINT NOT NULL, PEER BIGINT NOT NULL)
//! ```

use std::net::TcpStream;

use turborel::error::{Code, SqlError};

use super::steps::{number, quoted, rows, run};
use super::{RangeError, Result};
use crate::connection::Connection;

/// \[EXTENSION\] What a range with bounds is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It holds its keys.
    Serving,
    /// A split is giving it keys from its peer, and it holds none yet.
    Incoming,
    /// It is giving every key and record it holds to its peer.
    Merging,
    /// It gave every key and record it held to its peer.
    Forwarded,
}

impl State {
    /// Its letter in BOUNDS.
    pub(super) fn letter(self) -> char {
        match self {
            State::Serving => 'S',
            State::Incoming => 'I',
            State::Merging => 'M',
            State::Forwarded => 'F',
        }
    }

    /// The state of `letter`, as BOUNDS holds it.
    fn of(letter: &str) -> Option<State> {
        match letter.trim() {
            "S" => Some(State::Serving),
            "I" => Some(State::Incoming),
            "M" => Some(State::Merging),
            "F" => Some(State::Forwarded),
            _ => None,
        }
    }
}

/// \[EXTENSION\] A range's bounds, as its row of BOUNDS holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bounds {
    /// What it is doing.
    pub state: State,
    /// Its lowest key.
    pub low: String,
    /// The key past its last, none if it holds every key from `low` up.
    pub high: Option<String>,
    /// The range next below it, 0 for none.
    pub below: u64,
    /// The range next above it, 0 for none.
    pub above: u64,
    /// The range a split or a merge moves its keys from or to, 0 for none.
    pub peer: u64,
}

/// The keys a range holds: its lowest, and the key past its last if any.
pub(super) type Held = (String, Option<String>);

impl Bounds {
    /// \[EXTENSION\] Whether its keys run from `low` up to `high` take `key`,
    /// whatever its state.
    pub fn takes(&self, key: &str) -> bool {
        key >= self.low.as_str() && self.high.as_deref().is_none_or(|high| key < high)
    }

    /// The keys it holds, if it serves.
    pub(super) fn held(&self) -> Option<Held> {
        (self.state == State::Serving).then(|| (self.low.clone(), self.high.clone()))
    }

    /// The row of BOUNDS that holds it.
    pub(super) fn row(&self) -> String {
        let high = self.high.as_deref().map_or_else(|| "NULL".to_owned(), quoted);
        format!("(1, '{}', {}, {high}, {}, {}, {})", self.state.letter(), quoted(&self.low), self.below, self.above, self.peer)
    }
}

/// \[EXTENSION\] Where a step goes that does not run on the range asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Away {
    /// To this range, the keys the range asked holds if it serves.
    Moved(u64, Option<Held>),
    /// Nowhere yet: keys are moving to or from the range, so the step is
    /// asked again a moment later.
    Moving,
}

/// \[EXTENSION\] A step's outcome on a range with bounds or none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Placed<T> {
    /// It ran there, the keys the range holds given if it has bounds.
    Here(T, Option<Held>),
    /// It did not run there.
    Away(Away),
}

/// The error of bounds that make no sense, as one a node told.
pub(super) fn wrong(why: &str) -> RangeError {
    RangeError::Failed(crate::Failure::from(&SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3612: {why}"))))
}

/// \[EXTENSION\] Makes BOUNDS in `schema` if it is not there.
///
/// # Errors
///
/// As the definition fails.
pub(super) fn define(c: &mut Connection<TcpStream>, schema: &str) -> Result<()> {
    let made = run(c, &format!("SELECT COUNT(*) FROM {schema}.BOUNDS")).is_ok();
    if made {
        return run(c, "COMMIT");
    }
    run(c, "ROLLBACK")?;
    run(
        c,
        &format!(
            "CREATE TABLE {schema}.BOUNDS (ID INTEGER PRIMARY KEY, STATE CHAR(1) NOT NULL, LO VARCHAR(1000) NOT NULL, \
             HI VARCHAR(1000), BELOW BIGINT NOT NULL, ABOVE BIGINT NOT NULL, PEER BIGINT NOT NULL)"
        ),
    )?;
    run(c, "COMMIT")
}

/// \[EXTENSION\] The bounds of the range `c` is connected to, none if it
/// has none, read within the transaction `c` has begun.
///
/// # Errors
///
/// As the range's node fails the read; bounds of no state known.
pub(super) fn of(c: &mut Connection<TcpStream>, schema: &str) -> Result<Option<Bounds>> {
    let sql =
        format!("SELECT STATE, LO, COALESCE(HI, ''), CASE WHEN HI IS NULL THEN 1 ELSE 0 END, BELOW, ABOVE, PEER FROM {schema}.BOUNDS");
    let Some(row) = rows(c, &sql)?.into_iter().next() else { return Ok(None) };
    let letter = row.first().cloned().unwrap_or_default();
    let state = State::of(&letter).ok_or_else(|| wrong(&format!("BOUNDS holds the state {letter}")))?;
    let open = number(row.get(3)) == 1;
    let high = if open { None } else { row.get(2).cloned() };
    let low = row.get(1).cloned().unwrap_or_default();
    Ok(Some(Bounds { state, low, high, below: number(row.get(4)), above: number(row.get(5)), peer: number(row.get(6)) }))
}

/// \[EXTENSION\] Where a step on `key`, or on a transaction's record if none
/// is given, goes from a range of `bounds`: none if it runs there, as on
/// a range with no bounds. A key below the range goes toward BELOW and
/// one above toward ABOVE. A record goes nowhere from a range that
/// serves, since a record stays on its anchor. A range a merge forwarded
/// sends every step to its peer, and one keys are moving to or from holds
/// every step back.
///
/// # Errors
///
/// Bounds with no range toward a key they do not take.
pub(super) fn away(bounds: Option<&Bounds>, key: Option<&str>) -> Result<Option<Away>> {
    let Some(bounds) = bounds else { return Ok(None) };
    match bounds.state {
        State::Incoming | State::Merging => Ok(Some(Away::Moving)),
        State::Forwarded => Ok(Some(Away::Moved(bounds.peer, None))),
        State::Serving => {
            let Some(key) = key.filter(|key| !bounds.takes(key)) else { return Ok(None) };
            let toward = if key < bounds.low.as_str() { bounds.below } else { bounds.above };
            if toward == 0 {
                return Err(wrong(&format!("the range holding {} up holds no {key}, and names no range toward it", bounds.low)));
            }
            Ok(Some(Away::Moved(toward, bounds.held())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bounds serving `low` up to `high`, between ranges 1 and 3.
    fn serving(low: &str, high: Option<&str>) -> Bounds {
        Bounds { state: State::Serving, low: low.into(), high: high.map(Into::into), below: 1, above: 3, peer: 0 }
    }

    /// Verifies: [EXTENSION] RULES.md D3612, D3613. A range with no bounds
    /// runs every step. One serving runs a step on a key it takes and on a
    /// record, and sends a key below it toward BELOW and one at or past HI
    /// toward ABOVE, telling what it holds. One keys move to or from holds
    /// every step back, and one forwarded sends every step to its peer. A
    /// key is compared by its bytes, so "a\t" lies below "a ".
    #[test]
    fn a_step_runs_where_the_bounds_take_its_key() {
        assert_eq!(away(None, Some("x")).unwrap(), None);
        let middle = serving("f", Some("m"));
        let held = Some(("f".to_owned(), Some("m".to_owned())));
        assert_eq!(away(Some(&middle), Some("f")).unwrap(), None);
        assert_eq!(away(Some(&middle), None).unwrap(), None, "a record stays on its anchor");
        assert_eq!(away(Some(&middle), Some("e")).unwrap(), Some(Away::Moved(1, held.clone())));
        assert_eq!(away(Some(&middle), Some("m")).unwrap(), Some(Away::Moved(3, held)));
        assert!(away(Some(&serving("", None)), Some("zzz")).unwrap().is_none(), "the whole space");
        let edge = Bounds { below: 0, ..middle.clone() };
        assert!(away(Some(&edge), Some("a")).is_err(), "no range toward it");
        for state in [State::Incoming, State::Merging] {
            assert_eq!(away(Some(&Bounds { state, ..middle.clone() }), None).unwrap(), Some(Away::Moving), "{state:?}");
        }
        let forwarded = Bounds { state: State::Forwarded, peer: 7, ..middle.clone() };
        assert_eq!(away(Some(&forwarded), Some("g")).unwrap(), Some(Away::Moved(7, None)));
        assert!(serving("a ", None).takes("a "));
        assert!(!serving("a ", None).takes("a\t"), "bytes, not a collation padding with spaces");
        assert_eq!(middle.row(), "(1, 'S', 'f', 'm', 1, 3, 0)");
        assert_eq!(serving("o'k", None).row(), "(1, 'S', 'o''k', NULL, 1, 3, 0)");
    }
}
