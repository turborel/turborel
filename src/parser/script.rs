//! \[EXTENSION\] SCRIPT DATABASE (RULES.md D4160). No part of the standard
//! writes a database's definitions as SQL, so the statement is Turborel's
//! own. In the standard's notation:
//!
//! ```text
//! <script statement> ::=
//!       SCRIPT DATABASE [ <script schemas> ] [ <script rows> ]
//! <script schemas> ::=
//!       SCHEMA <schema name> [ { <comma> <schema name> }... ]
//! <script rows> ::=
//!       WITH DATA [ FILES ]
//! ```
//!
//! SCRIPT, DATABASE, DATA and FILES are no standard's `<reserved word>`s,
//! and stay `<regular identifier>`s everywhere else, matched as words here
//! alone.

use super::Parser;
use crate::error::Result;
use crate::lexer::{Tok, delim, kw};

/// \[EXTENSION\] The word that begins a `<script statement>`.
const SCRIPT: &str = "SCRIPT";
/// \[EXTENSION\] The word after SCRIPT.
const DATABASE: &str = "DATABASE";
/// \[EXTENSION\] The word after WITH that asks for rows.
const DATA: &str = "DATA";
/// \[EXTENSION\] The word after WITH DATA that asks for the queries of
/// files rather than the rows.
const FILES: &str = "FILES";

/// What a `<script rows>` asks of each table's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptRows {
    /// None written, so the script defines the objects alone.
    None,
    /// WITH DATA, an INSERT statement for each row.
    Inserts,
    /// WITH DATA FILES, the query of each table's rows, which a client
    /// writes to a file the script reads back.
    Files,
}

/// \[EXTENSION\] A `<script statement>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptStatement {
    /// The schemas named, each with where its name begins, none if the
    /// statement names none and so scripts every schema.
    pub schemas: Vec<(String, usize)>,
    /// What it asks of the rows.
    pub rows: ScriptRows,
}

/// Whether the tokens `first` and `second` begin a `<script statement>`,
/// not a query. They do if they are SCRIPT DATABASE, which no `<joined
/// table>` is, as a key word would follow its table's name.
pub fn begins_script_statement(first: Option<&Tok>, second: Option<&Tok>) -> bool {
    let (Some(Tok::Identifier(a)), Some(Tok::Identifier(b))) = (first, second) else { return false };
    a == SCRIPT && b == DATABASE
}

impl Parser {
    /// \[EXTENSION\] The `<script statement>` that begins here, read to the
    /// end of the statement.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 if it is not one.
    pub fn script_statement(&mut self) -> Result<ScriptStatement> {
        self.expect_word(SCRIPT)?;
        self.expect_word(DATABASE)?;
        let mut schemas = Vec::new();
        if self.accept_kw(kw::SCHEMA) {
            loop {
                let (_, name, at) = self.schema_name()?;
                schemas.push((name, at));
                if !self.accept_delim(delim::COMMA) {
                    break;
                }
            }
        }
        let rows = if self.accept_kw(kw::WITH) {
            self.expect_word(DATA)?;
            if self.accept_word(FILES) { ScriptRows::Files } else { ScriptRows::Inserts }
        } else {
            ScriptRows::None
        };
        self.end()?;
        Ok(ScriptStatement { schemas, rows })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The statement `sql` reads as.
    fn read(sql: &str) -> Result<ScriptStatement> {
        Parser::new(sql)?.script_statement()
    }

    /// Verifies: [EXTENSION] RULES.md D4160, R-TEST-8. A script statement
    /// begins SCRIPT DATABASE, by its first word (pair 1, 2) and its second
    /// (1, 3).
    #[test]
    fn its_beginning_shows_mcdc() {
        let at = |sql: &str| {
            let toks = crate::lexer::lex(sql).unwrap();
            begins_script_statement(toks.first().map(|t| &t.tok), toks.get(1).map(|t| &t.tok))
        };
        assert!(at("SCRIPT DATABASE"), "1");
        assert!(!at("SCRIPTS DATABASE"), "2");
        assert!(!at("SCRIPT DATA"), "3");
    }

    /// Verifies: [EXTENSION] RULES.md D4160. It names no schema and asks
    /// no rows, names schemas, asks INSERTs or files, and refuses what
    /// follows its end.
    #[test]
    fn it_reads_its_clauses() {
        assert_eq!(read("SCRIPT DATABASE").unwrap(), ScriptStatement { schemas: Vec::new(), rows: ScriptRows::None });
        let named = read("SCRIPT DATABASE SCHEMA a, \"b\" WITH DATA;").unwrap();
        assert_eq!(named.schemas.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["A", "b"]);
        assert_eq!(named.rows, ScriptRows::Inserts);
        assert_eq!(read("SCRIPT DATABASE WITH DATA FILES").unwrap().rows, ScriptRows::Files);
        assert!(read("SCRIPT DATABASE WITH ROWS").is_err(), "DATA is asked for");
        assert!(read("SCRIPT DATABASE SCHEMA").is_err(), "a schema is named");
        assert!(read("SCRIPT DATABASE X").is_err(), "nothing follows");
    }
}
