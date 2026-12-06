//! \[EXTENSION\] The statements that hand a range's keys off (RULES.md
//! D3793). ISO/IEC 9075:1992 has none. In its notation:
//!
//! ```text
//! <alter range statement> ::=
//!       ALTER RANGE <unsigned integer> <range hand-off>
//! <range hand-off> ::=
//!       BOUND
//!     | SPLIT AT <range key> INTO RANGE <unsigned integer>
//!     | MERGE INTO RANGE <unsigned integer>
//!     | MOVE BOUNDARY TO <range key>
//! <range key> ::=
//!       <table name> <left paren> <literal>
//!       [ { <comma> <literal> }... ] <right paren>
//! ```
//!
//! BOUND, SPLIT, MERGE, MOVE and BOUNDARY are no standard's `<reserved
//! word>`s, and stay `<regular identifier>`s everywhere else, matched as
//! words here alone, after ALTER RANGE and its number (`copies.rs`).

use super::Parser;
use crate::ast::{RangeAction, RangeKey, SqlStatement, UserStatement};
use crate::error::Result;
use crate::lexer::{Tok, delim, kw};

/// \[EXTENSION\] The words of a range's hand-offs.
const BOUND: &str = "BOUND";
const SPLIT: &str = "SPLIT";
const MERGE: &str = "MERGE";
const MOVE: &str = "MOVE";
const BOUNDARY: &str = "BOUNDARY";
const RANGE: &str = "RANGE";

impl Parser {
    /// \[EXTENSION\] The `<alter range statement>` of `range`, its number
    /// read, that hands its keys off.
    pub(super) fn range_hand_off(&mut self, range: (u64, usize)) -> Result<SqlStatement> {
        let action = if self.accept_word(BOUND) {
            RangeAction::Bound
        } else if self.accept_word(SPLIT) {
            self.expect_kw(kw::AT)?;
            let key = self.range_key()?;
            self.expect_kw(kw::INTO)?;
            RangeAction::Split(key, self.range_number()?)
        } else if self.accept_word(MERGE) {
            self.expect_kw(kw::INTO)?;
            RangeAction::Merge(self.range_number()?)
        } else if self.accept_word(MOVE) {
            self.expect_word(BOUNDARY)?;
            self.expect_kw(kw::TO)?;
            RangeAction::Move(self.range_key()?)
        } else {
            return Err(self.syntax("RESTORE, BOUND, SPLIT, MERGE or MOVE BOUNDARY"));
        };
        Ok(SqlStatement::User(UserStatement::HandRange { range, action }))
    }

    /// RANGE `<unsigned integer>`.
    fn range_number(&mut self) -> Result<u64> {
        self.expect_word(RANGE)?;
        let Tok::ExactNumeric(digits) = self.peek().clone() else { return Err(self.syntax("a range's number, an unsigned integer")) };
        let range = digits.parse::<u64>().map_err(|_| self.syntax("a range's number, an unsigned integer of at most 64 bits"))?;
        self.advance();
        Ok(range)
    }

    /// `<range key>`.
    fn range_key(&mut self) -> Result<RangeKey> {
        let table = self.table_name()?;
        self.expect_delim(delim::LEFT_PAREN)?;
        let mut values = vec![self.literal()?];
        while self.accept_delim(delim::COMMA) {
            values.push(self.literal()?);
        }
        self.expect_delim(delim::RIGHT_PAREN)?;
        Ok(RangeKey { table, values })
    }
}

// Unit tests of the statements' syntax (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
