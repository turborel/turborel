//! \[EXTENSION\] Statements of the connections a server serves (RULES.md
//! D42). One ends a connection, the other cancels what it runs, each
//! named by its ID in INFORMATION_SCHEMA.CONNECTIONS. Two more open and
//! close a database the server serves beside its default (RULES.md
//! D1552). ISO/IEC 9075:1992 has none. In its notation:
//!
//! ```text
//! <end connection statement> ::=
//!       END CONNECTION <connection identifier>
//! <cancel connection statement> ::=
//!       CANCEL CONNECTION <connection identifier>
//! <connection identifier> ::= <unsigned integer>
//! <open database statement> ::= OPEN DATABASE <database name>
//! <close database statement> ::= CLOSE DATABASE <database name>
//! <database name> ::= <identifier>
//! ```
//!
//! END and CONNECTION are `<reserved word>`s; CANCEL is not one, and stays
//! a `<regular identifier>` everywhere else, matched as a word here alone
//! (as the levels of isolation are, `parser/session.rs`). OPEN and CLOSE
//! are `<reserved word>`s that begin the cursor statements too, and
//! DATABASE is no key word. So a database statement begins at OPEN or
//! CLOSE, then the word DATABASE, then an `<identifier>`, and OPEN or
//! CLOSE of a cursor named DATABASE is still read as one.

use super::Parser;
use crate::ast::{ServedStatement, SqlStatement};
use crate::error::{Code, Result, SqlError};
use crate::lexer::{Tok, kw};

/// \[EXTENSION\] The word that begins a `<cancel connection statement>`. It
/// is a `<regular identifier>` elsewhere, as no standard reserves it.
pub(crate) const CANCEL: &str = "CANCEL";
/// \[EXTENSION\] The word after OPEN or CLOSE that begins a database
/// statement (RULES.md D1552). It is a `<regular identifier>` elsewhere.
const DATABASE: &str = "DATABASE";

impl Parser {
    /// Whether a `<cancel connection statement>` begins here. It does at
    /// CANCEL, then CONNECTION.
    pub(super) fn at_cancel_connection(&self) -> bool {
        let Tok::Identifier(word) = self.peek() else { return false };
        word == CANCEL && self.next_is_kw(kw::CONNECTION)
    }

    /// `<end connection statement>` or `<cancel connection statement>`,
    /// as the first word, END or CANCEL (`at_cancel_connection`), says.
    pub(super) fn served_statement(&mut self) -> Result<SqlStatement> {
        let end = self.is_kw(kw::END);
        self.advance();
        self.expect_kw(kw::CONNECTION)?;
        let id = self.connection_identifier()?;
        Ok(SqlStatement::Served(if end { ServedStatement::End { id } } else { ServedStatement::Cancel { id } }))
    }

    /// Whether an `<open database statement>` or a `<close database
    /// statement>` begins here. It does at OPEN or CLOSE, then the word
    /// DATABASE, then an `<identifier>`.
    pub(super) fn at_served_database(&self) -> bool {
        let (Tok::KeyWord(first), Tok::Identifier(word), Tok::Identifier(_)) = (self.peek(), self.peek_at(1), self.peek_at(2)) else {
            return false;
        };
        (*first == kw::OPEN || *first == kw::CLOSE) && word == DATABASE
    }

    /// `<open database statement>` or `<close database statement>`, as
    /// the first word, OPEN or CLOSE (`at_served_database`), says.
    pub(super) fn served_database(&mut self) -> Result<SqlStatement> {
        let open = self.is_kw(kw::OPEN);
        self.advance();
        self.advance();
        let at = self.here();
        let name = self.identifier()?;
        Ok(SqlStatement::Served(if open { ServedStatement::Open { name, at } } else { ServedStatement::Close { name, at } }))
    }

    /// `<connection identifier>` ::= `<unsigned integer>`. It gives its
    /// value, and where it begins.
    fn connection_identifier(&mut self) -> Result<(u64, usize)> {
        let at = self.here();
        let Tok::ExactNumeric(digits) = self.peek().clone() else {
            return Err(self.syntax("expected a <connection identifier>, an <unsigned integer>"));
        };
        if !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(self.syntax("expected a <connection identifier>, an <unsigned integer>"));
        }
        let id = digits.parse().map_err(|_| {
            SqlError::at(Code::Unsupported, at, format!("[DESIGN] {digits} is larger than the largest connection identifier, {}", u64::MAX))
        })?;
        self.advance();
        Ok((id, at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The statement `sql` is.
    fn parsed(sql: &str) -> Result<SqlStatement> {
        Parser::new(sql)?.sql_statement()
    }

    /// Verifies: [EXTENSION] RULES.md D1552. OPEN DATABASE and CLOSE DATABASE
    /// read the `<identifier>` after them, a regular one folded to upper
    /// case and a delimited one kept, and where it begins. OPEN and CLOSE of
    /// a cursor, one named DATABASE among them, are a cursor's still.
    #[test]
    fn open_and_close_database_are_read_beside_cursors() {
        let shown = |sql: &str| format!("{:?}", parsed(sql).unwrap());
        assert_eq!(shown("OPEN DATABASE sales"), r#"Served(Open { name: "SALES", at: 14 })"#);
        assert_eq!(shown("close database \"Hr\""), r#"Served(Close { name: "Hr", at: 15 })"#);
        assert_eq!(shown("OPEN DATABASE"), r#"Open("DATABASE")"#, "a cursor named DATABASE");
        assert_eq!(shown("CLOSE C"), r#"Close("C")"#);
    }
}
