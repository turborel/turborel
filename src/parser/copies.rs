//! \[EXTENSION\] The statements of copies of a database (RULES.md D1543).
//! ISO/IEC 9075:1992 has none. In its notation:
//!
//! ```text
//! <create copy statement> ::=
//!       CREATE DATABASE COPY <character string literal>
//!       [ AS OF <copy point> ]
//! <copy point> ::=
//!       POSITION <unsigned integer>
//!     | TIMESTAMP <character string literal>
//!     | RESTORE POINT <identifier>
//! <drop copy statement> ::=
//!       DROP DATABASE COPY <character string literal>
//! ```
//!
//! DATABASE, COPY, RESTORE and POINT are no standard's `<reserved word>`s,
//! and stay `<regular identifier>`s everywhere else, matched as words here
//! alone. A statement of copies begins CREATE or DROP, then DATABASE COPY,
//! which no `<schema definition>` or `<drop schema statement>` begins.

use super::Parser;
use crate::ast::{CopyPoint, SqlStatement, UserStatement};
use crate::error::Result;
use crate::lexer::{Tok, kw};

/// \[EXTENSION\] The word after CREATE or DROP.
const DATABASE: &str = "DATABASE";
/// \[EXTENSION\] The word after DATABASE.
const COPY: &str = "COPY";
/// \[EXTENSION\] The word of a restore point's `<copy point>`.
const RESTORE: &str = "RESTORE";
/// \[EXTENSION\] The word after RESTORE.
const POINT: &str = "POINT";

/// Whether token `t` is the word `word`.
fn is_word(t: &Tok, word: &str) -> bool {
    if let Tok::Identifier(s) = t { s == word } else { false }
}

impl Parser {
    /// Whether a statement of copies begins here.
    pub(super) fn at_copy_statement(&self) -> bool {
        let verb = self.is_kw(kw::CREATE) || self.is_kw(kw::DROP);
        verb && is_word(self.peek_at(1), DATABASE) && is_word(self.peek_at(2), COPY)
    }

    /// The statement of copies that begins here (`at_copy_statement`).
    pub(super) fn copy_statement(&mut self) -> Result<SqlStatement> {
        let create = self.accept_kw(kw::CREATE);
        if !create {
            self.expect_kw(kw::DROP)?;
        }
        self.expect_word(DATABASE)?;
        self.expect_word(COPY)?;
        let at = self.here();
        let location = (self.character_string_literal("copy's location")?, at);
        if !create {
            return Ok(SqlStatement::User(UserStatement::DropCopy { location }));
        }
        let point = if self.accept_kw(kw::AS) {
            self.expect_kw(kw::OF)?;
            self.copy_point()?
        } else {
            CopyPoint::End
        };
        Ok(SqlStatement::User(UserStatement::CreateCopy { location, point }))
    }

    /// `<copy point>`.
    fn copy_point(&mut self) -> Result<CopyPoint> {
        if self.accept_kw(kw::POSITION) {
            let Tok::ExactNumeric(digits) = self.peek().clone() else { return Err(self.syntax("a log position, an unsigned integer")) };
            let position = digits.parse::<u64>().map_err(|_| self.syntax("a log position, an unsigned integer of at most 64 bits"))?;
            self.advance();
            return Ok(CopyPoint::Position(position));
        }
        if self.accept_kw(kw::TIMESTAMP) {
            let at = self.here();
            return Ok(CopyPoint::Timestamp(self.character_string_literal("timestamp string")?, at));
        }
        self.expect_word(RESTORE)?;
        self.expect_word(POINT)?;
        Ok(CopyPoint::Point(self.identifier()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The statement `sql` is.
    fn parsed(sql: &str) -> UserStatement {
        let mut p = Parser::new(sql).unwrap();
        assert!(p.at_copy_statement(), "{sql}");
        match p.copy_statement().unwrap() {
            SqlStatement::User(u) => u,
            other => panic!("{other:?}"),
        }
    }

    /// Whether the statement `sql` begins is one of copies.
    fn at(sql: &str) -> bool {
        Parser::new(sql).unwrap().at_copy_statement()
    }

    /// Verifies: [EXTENSION] RULES.md D1543, R-TEST-8. A statement of copies
    /// begins CREATE or DROP (pairs 1 and 2, 1 and 3), then DATABASE (1, 4),
    /// then COPY (1, 5).
    #[test]
    fn its_beginning_shows_mcdc() {
        assert!(at("CREATE DATABASE COPY 'c'"), "1");
        assert!(at("DROP DATABASE COPY 'c'"), "2");
        assert!(!at("ALTER DATABASE COPY 'c'"), "3");
        assert!(!at("CREATE DATABASES COPY 'c'"), "4");
        assert!(!at("CREATE DATABASE COPIES 'c'"), "5");
    }

    /// Verifies: [EXTENSION] RULES.md D1543. Each `<copy point>` is read,
    /// and none written is the log's end. A position past 64 bits is
    /// refused.
    #[test]
    fn each_point_is_read() {
        let point = |sql: &str| match parsed(sql) {
            UserStatement::CreateCopy { point, .. } => point,
            other => panic!("{other:?}"),
        };
        assert_eq!(point("CREATE DATABASE COPY 'c'"), CopyPoint::End);
        assert_eq!(point("CREATE DATABASE COPY 'c' AS OF POSITION 42"), CopyPoint::Position(42));
        assert_eq!(point("CREATE DATABASE COPY 'c' AS OF RESTORE POINT p1"), CopyPoint::Point("P1".into()));
        assert!(
            matches!(point("CREATE DATABASE COPY 'c' AS OF TIMESTAMP '2026-11-30 10:00:00'"), CopyPoint::Timestamp(t, _) if t.starts_with("2026"))
        );
        assert!(matches!(parsed("DROP DATABASE COPY '/c'"), UserStatement::DropCopy { location } if location.0 == "/c"));
        let mut p = Parser::new("CREATE DATABASE COPY 'c' AS OF POSITION 99999999999999999999").unwrap();
        assert!(p.copy_statement().is_err());
    }
}
