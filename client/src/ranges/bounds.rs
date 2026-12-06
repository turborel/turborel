//! \[EXTENSION\] The keys a range holds, as the client's moves keep them
//! (RULES.md D3612). A range keeps them in the table BOUNDS of the
//! client's schema, in one row. A range with no row keeps no bounds. A
//! range with one holds the keys from LO up to HI, none past it if HI is
//! null, compared as Rust compares strings, by their bytes, never by SQL's
//! collation, so every move agrees on every key.
//!
//! STATE says what the range is doing. S, serving, holds its keys. I,
//! incoming, is being given keys by a split from PEER and holds none yet.
//! M, merging, is giving all it holds to PEER, the range below it. F,
//! forwarded, gave all it held to PEER and holds nothing. BELOW and ABOVE
//! name the ranges next to it, toward lower and higher keys, or 0 for
//! none.
//!
//! ```sql
//! CREATE TABLE BOUNDS (ID INTEGER PRIMARY KEY, STATE CHAR(1) NOT NULL,
//!   LO VARCHAR(1000) NOT NULL, HI VARCHAR(1000), BELOW BIGINT NOT NULL,
//!   ABOVE BIGINT NOT NULL, PEER BIGINT NOT NULL)
//! ```

use turborel::error::{Code, SqlError};

use super::sql::{number, quoted, rows, run};
use super::{RangeError, Result};
use crate::agent::Connected;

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

impl Bounds {
    /// \[EXTENSION\] Whether its keys run from `low` up to `high` take `key`,
    /// whatever its state.
    pub fn takes(&self, key: &str) -> bool {
        key >= self.low.as_str() && self.high.as_deref().is_none_or(|high| key < high)
    }

    /// The row of BOUNDS that holds it.
    pub(super) fn row(&self) -> String {
        let high = self.high.as_deref().map_or_else(|| "NULL".to_owned(), quoted);
        format!("(1, '{}', {}, {high}, {}, {}, {})", self.state.letter(), quoted(&self.low), self.below, self.above, self.peer)
    }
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
pub(super) fn define(c: &mut Connected, schema: &str) -> Result<()> {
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
pub(super) fn of(c: &mut Connected, schema: &str) -> Result<Option<Bounds>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Bounds serving `low` up to `high`, between ranges 1 and 3.
    fn serving(low: &str, high: Option<&str>) -> Bounds {
        Bounds { state: State::Serving, low: low.into(), high: high.map(Into::into), below: 1, above: 3, peer: 0 }
    }

    /// Verifies: [EXTENSION] RULES.md D3612. Bounds take the keys from
    /// their lowest up to the key past their last, every key from the
    /// lowest up if they have no end. A key is compared by its bytes, so
    /// "a\t" lies below "a ". The row of BOUNDS holding them writes a
    /// missing end as NULL and doubles a key's quotes.
    #[test]
    fn bounds_take_their_keys_by_bytes() {
        let middle = serving("f", Some("m"));
        assert!(middle.takes("f") && middle.takes("l"));
        assert!(!middle.takes("e") && !middle.takes("m"), "below its lowest, at its end");
        assert!(serving("", None).takes("zzz"), "the whole space");
        assert!(serving("a ", None).takes("a "));
        assert!(!serving("a ", None).takes("a\t"), "bytes, not a collation padding with spaces");
        assert_eq!(middle.row(), "(1, 'S', 'f', 'm', 1, 3, 0)");
        assert_eq!(serving("o'k", None).row(), "(1, 'S', 'o''k', NULL, 1, 3, 0)");
    }
}
