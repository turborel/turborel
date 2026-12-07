//! \[EXTENSION\] Direct invocation of SQL [ISO/IEC 9075:1992 §20]. A
//! session is given statements one at a time, as a client of a server gives
//! them. Each is a `<direct SQL statement>`. It may be a query, whose rows
//! are read as they are fetched, a `<schema definition>`, or any other
//! statement.

use std::borrow::Cow;

use super::area::commands;
use super::{Completion, Direct, Session};
use crate::ast::AccessMode;
use crate::error::{Code, Result, fail};
use crate::graph::algo::SCHEMA;
use crate::lexer::{Lexed, Tok, Token, lex, lex_head, lexed};
use crate::params::Params;
use crate::parser::{CANCEL, Parser, begins_word_statement, explained};

mod script;

/// The tokens that tell a statement apart, at most (`explained`).
const HEAD: usize = 4;

/// The tokens of `whole` that `lex_head` gives of its text, its first
/// `HEAD`, ended with `Tok::End` only if no character follows them.
fn head_of(whole: &Lexed) -> &[Token] {
    let toks = whole.toks.as_slice();
    // The tokens before the end, which `lex` adds.
    let before = toks.len().saturating_sub(1);
    let ends = before < HEAD || (before == HEAD && toks.get(HEAD.saturating_sub(1)).is_some_and(|t| t.end == whole.chars.len()));
    let shown = if ends { before.saturating_add(1) } else { HEAD };
    toks.get(..shown).unwrap_or(toks)
}

impl Session {
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §20.1, §20.2] A `<direct SQL
    /// statement>`. A `<direct select statement: multiple rows>`, a `<query
    /// expression>` with an optional ORDER BY, gives its rows as a cursor
    /// read as it is fetched from. A `<schema definition>` of the session's
    /// own is made in the session's transaction \[§20.1 GR6b ii, iii\]. Any
    /// other statement runs as `run` runs it, and gives its completion. It
    /// has no parameters \[§20.1 SR1\].
    ///
    /// # Errors
    ///
    /// As for `open_cursor` or `run`, or for a `<schema definition>` made
    /// in a transaction. SQLCODE -104 for a schema of another authorization
    /// identifier. SQLCODE -917 for one in a READ ONLY transaction.
    pub fn direct(&self, sql: &str) -> Result<Direct> {
        self.logged(sql, || self.direct_unlogged(sql))
    }

    /// `direct`'s work, whose entry in its user's log `direct` keeps.
    fn direct_unlogged(&self, sql: &str) -> Result<Direct> {
        // It is told apart by its first tokens. It is lexed whole once,
        // here, and a statement run is parsed from those tokens. A text
        // that does not lex whole is told apart by its first tokens alone,
        // as `lex_head` gives them, and fails as it is parsed. A property
        // statement, whose parenthesis may be long, is told apart by all
        // its tokens.
        let whole = lexed(sql);
        let mut tokens = match &whole {
            Ok(whole) => Cow::Borrowed(head_of(whole)),
            Err(_) => Cow::Owned(lex_head(sql, HEAD)?),
        };
        if let Some(Tok::Identifier(w)) = tokens.first().map(|t| &t.tok)
            && w == SCHEMA
        {
            tokens = match &whole {
                Ok(whole) => Cow::Borrowed(whole.toks.as_slice()),
                Err(_) => Cow::Owned(lex(sql)?),
            };
        }
        let mut words = tokens.iter().map(|t| &t.tok);
        let (first, second) = (words.next(), words.next());
        // [EXTENSION] EXPLAIN, no key word, may come before a query or a
        // data change. EXPLAIN ANALYZE, ANALYZE no key word, runs it.
        if let Some((query, analyze)) = explained(tokens.iter().map(|t| &t.tok)) {
            // The query, after as many spaces as EXPLAIN took, so its
            // errors are placed in the statement as written.
            let at = tokens.get(query).map_or(0, |t| t.start);
            let rest = format!("{}{}", " ".repeat(at), sql.chars().skip(at).collect::<String>());
            let rows = if analyze { self.analyze_rows(&rest) } else { self.explain_rows(&rest) };
            return rows.map(Direct::Rows);
        }
        // [EXTENSION] SCRIPT DATABASE gives its statements as rows, as a
        // query does (RULES.md D4160).
        if crate::parser::begins_script_statement(first, second) {
            return self.script_rows(sql).map(Direct::Rows);
        }
        // [EXTENSION] EXECUTE GQL, and each statement of a GQL session.
        if let Some(done) = self.gql_direct(sql, first)? {
            return Ok(done);
        }
        // [ISO/IEC 9075:1992 §7.10] A query may begin with a table's name,
        // or MODULE's, as a <joined table>. No other statement begins so
        // but these. CANCEL CONNECTION is one \[EXTENSION\], as no table's
        // name is followed by CONNECTION, reserved. The statements a word
        // begins are others, such as TRUNCATE TABLE and MERGE INTO [ISO/IEC
        // 9075-2:2023 §14.10, §14.12] (`begins_word_statement`). A property
        // statement is one too. \[EXTENSION\] A Cypher query begins with
        // MATCH [GS §10.3].
        let named_cancel = if let Some(Tok::Identifier(w)) = first { w == CANCEL } else { false };
        let word_statement = (named_cancel && matches!(second, Some(Tok::KeyWord("CONNECTION")))) || begins_word_statement(first, second);
        let property = crate::parser::graph_algo::begins_property_statement(tokens.iter().map(|t| &t.tok));
        let joined = (matches!(first, Some(Tok::Identifier(_) | Tok::Introducer(_))) && !word_statement && !property)
            || matches!((first, second), (Some(Tok::KeyWord("MODULE")), Some(Tok::Delimiter("."))));
        if joined || matches!(first, Some(Tok::KeyWord("SELECT" | "VALUES" | "TABLE" | "WITH" | "MATCH") | Tok::Delimiter("("))) {
            drop(tokens);
            return self.open_lexed(sql, Some(whole)).map(Direct::Rows);
        }
        if matches!((first, second), (Some(Tok::KeyWord("CREATE")), Some(Tok::KeyWord("SCHEMA")))) {
            return self.own_schema(sql).map(Direct::Done);
        }
        drop(tokens);
        self.execute_as(sql, &mut Params::new(), None, Some(whole)).map(Direct::Done)
    }

    /// Runs an `<SQL statement>` with no parameters.
    ///
    /// # Errors
    ///
    /// As for `execute`.
    pub fn run(&self, sql: &str) -> Result<Completion> {
        self.execute(sql, &mut Params::new())
    }

    /// \[DESIGN\] [ISO/IEC 9075:1992 §11.1 AR1] The privileges a `<schema
    /// definition>` needs are implementation-defined. Through a session the
    /// schema, of any name, must be the session's own. Its AUTHORIZATION is
    /// the session's authorization identifier, written or implicit
    /// \[SR2b\], or a role enabled for it [ISO/IEC 9075-2:2023 §4.42.4]. So
    /// a user cannot create objects in another's name. `Database::schema`,
    /// the operator's, may create any.
    fn own_schema(&self, sql: &str) -> Result<Completion> {
        self.emptied((commands::CREATE_SCHEMA, commands::UNRECOGNIZED));
        // [EXTENSION] Made on every range of a spanning database (RULES.md D3786).
        let made = self.db.snapshot().and_then(|st| self.spreading((true, sql, &st), || self.schema_owned(sql)));
        self.diagnosed(made, |done| done.sqlstate())
    }

    /// Makes `own_schema`'s `<schema definition>` `sql`.
    fn schema_owned(&self, sql: &str) -> Result<Completion> {
        // [ISO/IEC 9075:1992 §20.1 GR6b iii, iv] An SQL-schema statement is
        // not made in a READ ONLY transaction, the one active or the next.
        let active = self.inner.borrow().tx.is_some();
        let access = if active { Some(self.mode.get().access) } else { self.next.get().map(|mode| mode.access) };
        if access == Some(AccessMode::ReadOnly) {
            return fail(
                Code::TransactionState,
                "[ISO/IEC 9075:1992 §20.1 GR6b iv] a <schema definition> in a READ ONLY transaction".to_owned(),
            );
        }
        let schema = Parser::for_stored(sql)?.schema()?;
        let (st, authorization) = (self.db.snapshot()?, self.authorization());
        let cell = authorization.of(st.catalog.roles()).cell;
        if let Some(other) = schema.auth.as_ref().filter(|a| !cell.includes(a)) {
            return fail(
                Code::Privilege,
                format!("[ISO/IEC 9075:1992 §11.1 AR1] {} may create its own schema only, not {other}'s", self.auth()),
            );
        }
        self.schema_in_transaction(sql, &schema.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D521. The tokens a direct statement is
    /// told apart by, taken from its text lexed whole, are those
    /// `lex_head` gives, ended alike, of a text of fewer tokens than the
    /// head, of as many, with a separator or a comment after or none, and
    /// of more.
    #[test]
    fn a_direct_statements_head_is_taken_from_its_one_lexing() {
        let texts = ["COMMIT", "COMMIT ", "A B C D", "A B C D ", "A B C D -- note\n", "INSERT INTO T VALUES (1)", "SELECT 'x' FROM T", ""];
        for sql in texts {
            let whole = lexed(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            let alone = lex_head(sql, HEAD).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
            let spans = |toks: &[Token]| toks.iter().map(|t| (t.tok.clone(), t.start, t.end)).collect::<Vec<_>>();
            assert_eq!(spans(head_of(&whole)), spans(&alone), "{sql:?}");
        }
    }
}
