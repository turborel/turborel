//! The data statements of a procedure [X3.135-1986 §8; ISO/IEC 9075:1992
//! §13]. They are OPEN, CLOSE, positioned and searched DELETE and UPDATE,
//! and their SET clauses, and TRUNCATE TABLE [ISO/IEC 9075-2:2023 §14.10].
//! Here also is where MERGE begins [§14.12].

use super::Parser;
use super::generated::RESTART;
use super::psm::{RESIGNAL, SIGNAL};
use super::routines::{CALL, RETURN};
use crate::ast::{DynamicStatement, SetClause, SqlStatement, TableName, UpdateSource, ValueExpression};
use crate::error::Result;
use crate::lexer::{Tok, delim, kw};

/// [ISO/IEC 9075-2:2023 §14.10] The word that begins a `<truncate table
/// statement>`. SQL:2023 reserves it and SQL-92 does not, so it stays a
/// `<regular identifier>` elsewhere.
pub(crate) const TRUNCATE: &str = "TRUNCATE";
/// \[EXTENSION\] The word that begins `EXPLAIN <cursor specification>`,
/// a direct statement showing a query's plan (`db/explain.rs`). No
/// standard reserves it, so it stays a `<regular identifier>` elsewhere.
pub(crate) const EXPLAIN: &str = "EXPLAIN";
/// \[EXTENSION\] The word that, right after EXPLAIN and before a query,
/// makes it `EXPLAIN ANALYZE <cursor specification>`, which runs the
/// query (`db/explain/analyzed.rs`). No standard reserves it either, so a
/// table may be named ANALYZE.
pub(crate) const ANALYZE: &str = "ANALYZE";

/// Whether `tok` may begin the `<cursor specification>` of EXPLAIN. It may
/// if it is SELECT, VALUES, TABLE, WITH, MATCH or a parenthesis.
fn begins_query(tok: Option<&Tok>) -> bool {
    matches!(tok, Some(Tok::KeyWord(kw::SELECT | kw::VALUES | kw::TABLE | kw::WITH | kw::MATCH) | Tok::Delimiter(delim::LEFT_PAREN)))
}

/// \[EXTENSION\] Whether `first` and `second` begin a data change
/// statement EXPLAIN ANALYZE runs (RULES.md D622). That is INSERT, UPDATE
/// or DELETE, each reserved, or MERGE, then INTO or WITH, as
/// `begins_word_statement` reads MERGE.
pub(crate) fn begins_change(first: Option<&Tok>, second: Option<&Tok>) -> bool {
    let merge = matches!((first, second), (Some(Tok::Identifier(w)), Some(Tok::KeyWord(kw::INTO | kw::WITH))) if w == MERGE);
    merge || matches!(first, Some(Tok::KeyWord(kw::INSERT | kw::UPDATE | kw::DELETE)))
}

/// \[EXTENSION\] If the tokens of a direct statement begin `EXPLAIN [ ANALYZE ]
/// <cursor specification>` or `EXPLAIN [ ANALYZE ] <data change statement>`,
/// the place among them where the explained statement begins, and whether
/// ANALYZE is written.
///
/// EXPLAIN is followed by a query's first token or a data change's first
/// tokens (RULES.md D980). EXPLAIN ANALYZE is followed by the same, except
/// that a parenthesis must also be followed by a query's first token. A
/// table named EXPLAIN with the correlation name ANALYZE and a list of
/// columns has a column's name after its parenthesis.
pub(crate) fn explained<'t>(mut tokens: impl Iterator<Item = &'t Tok>) -> Option<(usize, bool)> {
    let (first, second, third, fourth) = (tokens.next(), tokens.next(), tokens.next(), tokens.next());
    if !matches!(first, Some(Tok::Identifier(w)) if w == EXPLAIN) {
        return None;
    }
    // No query begins with a table named EXPLAIN followed by INSERT,
    // UPDATE or DELETE, all reserved, nor by MERGE then INTO or WITH.
    if begins_query(second) || begins_change(second, third) {
        return Some((1, false));
    }
    let analyze = matches!(second, Some(Tok::Identifier(w)) if w == ANALYZE);
    let parenthesis = matches!(third, Some(Tok::Delimiter(delim::LEFT_PAREN)));
    let query = begins_query(third) && (!parenthesis || begins_query(fourth));
    (analyze && (query || begins_change(third, fourth))).then_some((2, true))
}

/// Whether the tokens `first` and `second` begin a `<truncate table
/// statement>`, not a query. They do if they are TRUNCATE, then TABLE.
/// TABLE is reserved, and no table's name is followed by it in a `<joined
/// table>`.
fn begins_truncate(first: Option<&Tok>, second: Option<&Tok>) -> bool {
    matches!((first, second), (Some(Tok::Identifier(w)), Some(Tok::KeyWord(kw::TABLE))) if w == TRUNCATE)
}

/// [ISO/IEC 9075-2:2023 §14.12] The word that begins a `<merge
/// statement>`. SQL:2023 reserves it and SQL-92 does not, so it stays a
/// `<regular identifier>` elsewhere.
pub(crate) const MERGE: &str = "MERGE";

/// Whether the tokens `first` and `second` begin a statement a word
/// begins, not a query. These are TRUNCATE then TABLE, and MERGE then INTO
/// or WITH. TABLE, INTO and WITH are reserved, and no table's name is
/// followed by one in a `<joined table>`. The others are CALL then a name,
/// or RETURN [ISO/IEC 9075-2:2023 §16.1, §16.2], as a statement is read
/// (`at_call`, `at_return`); SIGNAL, RESIGNAL or a label; a locator's
/// statement; a savepoint's statement [§17.5, §17.6]; a statement of
/// backups; and \[EXTENSION\] COMMENT then ON (`parser/comment.rs`).
pub(crate) fn begins_word_statement(first: Option<&Tok>, second: Option<&Tok>) -> bool {
    let merge = matches!((first, second), (Some(Tok::Identifier(w)), Some(Tok::KeyWord(kw::INTO | kw::WITH))) if w == MERGE);
    let call = matches!((first, second), (Some(Tok::Identifier(w)), Some(Tok::Identifier(_) | Tok::KeyWord(_))) if w == CALL);
    let returned = matches!(first, Some(Tok::Identifier(w)) if w == RETURN);
    // [ISO/IEC 9075-4:2006 draft §17.2, §17.3, §14.1] SIGNAL, RESIGNAL, and
    // a labelled control statement, which `control_statement` refuses
    // prepared [§4.10.6].
    let signal = matches!(first, Some(Tok::Identifier(w)) if w == SIGNAL || w == RESIGNAL);
    let labelled = matches!((first, second), (Some(Tok::Identifier(_)), Some(Tok::Delimiter(delim::COLON))));
    begins_truncate(first, second)
        || merge
        || call
        || returned
        || signal
        || labelled
        || super::locators::begins_locator_statement(first, second)
        || super::savepoints::begins_savepoint_statement(first, second)
        || super::backup::begins_backup_statement(first, second)
        || super::script::begins_script_statement(first, second)
        || super::comment::begins_comment(first, second)
}

impl Parser {
    /// [X3.135-1986 §8.1, §8.8] CLOSE or OPEN `<cursor name>`; [ISO/IEC
    /// 9075:1992 §17.14, §17.16] of an `<extended cursor name>`, or OPEN
    /// with a `<using clause>`.
    pub(super) fn open_or_close(&mut self) -> Result<SqlStatement> {
        // [EXTENSION] OPEN or CLOSE DATABASE, of a served database (RULES.md D1552).
        if self.at_served_database() {
            return self.served_database();
        }
        let open = self.is_kw(kw::OPEN);
        self.advance();
        if let Some(dynamic) = self.dynamic_open_or_close(open)? {
            return Ok(dynamic);
        }
        let at = self.here();
        let cursor = self.identifier()?;
        if !open {
            return Ok(SqlStatement::Close(cursor));
        }
        Ok(self.dynamic_open_using(&cursor, at)?.unwrap_or(SqlStatement::Open(cursor)))
    }

    /// [X3.135-1986 §8.4, §8.5] DELETE FROM `<table name>`
    ///     {WHERE CURRENT OF `<cursor name>` | \[WHERE `<search condition>`\]};
    ///     [ISO/IEC 9075-14:2006 draft §14.3] DELETE \[WITH `<XML lexically
    ///     scoped options>`\] FROM, of a searched one alone.
    pub(super) fn delete_statement(&mut self) -> Result<SqlStatement> {
        self.expect_kw(kw::DELETE)?;
        // [ISO/IEC 9075:1992 §17.19] a <preparable dynamic delete statement:
        // positioned> of no table.
        if self.dynamic.is_some() && self.is_kw(kw::WHERE) {
            let (table, cursor) = self.preparable_positioned()?;
            return Ok(SqlStatement::DeletePositioned { table, only: false, cursor });
        }
        let xml = self.with_scoped_options()?.map(Box::new);
        self.expect_kw(kw::FROM)?;
        let (table, only) = self.target_table()?;
        let portion = self.for_portion()?;
        if !self.accept_kw(kw::WHERE) {
            return Ok(SqlStatement::DeleteSearched { table, only, portion, where_clause: None, xml });
        }
        if portion.is_none() && xml.is_none() && self.accept_kw(kw::CURRENT) {
            self.expect_kw(kw::OF)?;
            if let Some(cursor) = self.dynamic_current_of()? {
                return Ok(SqlStatement::Dynamic(Box::new(DynamicStatement::DeletePositioned { table, only, cursor })));
            }
            let at = self.here();
            return Ok(SqlStatement::DeletePositioned { table, only, cursor: (self.identifier()?, at) });
        }
        Ok(SqlStatement::DeleteSearched { table, only, portion, where_clause: Some(self.search_condition()?), xml })
    }

    /// The statement a word, not a key word, begins, if one does, read to
    /// its end. The words are those of GQL (`parser/gql.rs`), backups
    /// (`parser/backup.rs`), copies (`parser/copies.rs`), \[EXTENSION\] CANCEL CONNECTION
    /// (`parser/served.rs`), SCRIPT DATABASE, refused (`parser/script.rs`),
    /// TRUNCATE TABLE, COMMENT ON (`parser/comment.rs`), MERGE (`parser/merge.rs`),
    /// CALL, INTO PROPERTY (`parser/graph_algo.rs`), RETURN, COPY and PIPE
    /// ROW of a descriptor (`parser/ptf.rs`), locators
    /// (`parser/locators.rs`), and savepoints (`parser/savepoints.rs`).
    pub(super) fn word_statement(&mut self) -> Result<Option<SqlStatement>> {
        // [EXTENSION] EXECUTE GQL, and the statements of GQL graphs.
        let stmt = if let Some(gql) = self.gql_sql_statement()? {
            gql
        } else if self.at_backup_statement() {
            self.backup_statement()?
        } else if super::script::begins_script_statement(Some(self.peek()), Some(self.peek_at(1))) {
            // [EXTENSION] It gives rows, as a query does (RULES.md D4160).
            return Err(self.rule("[EXTENSION] SCRIPT DATABASE gives rows, so it runs as a direct statement or a cursor's, not alone"));
        } else if self.at_copy_statement() {
            self.copy_statement()?
        } else if self.at_restore_range() {
            self.restore_range()?
        } else if self.at_cancel_connection() {
            self.served_statement()?
        } else if self.at_truncate() {
            self.truncate_statement()?
        } else if self.at_comment() {
            // [EXTENSION] COMMENT ON (RULES.md D3580).
            self.comment_statement()?
        } else if self.at_merge() {
            self.merge_statement()?
        } else if self.at_call() {
            SqlStatement::Call(self.call_statement()?)
        } else if self.at_graph_algorithm() {
            self.property_statement()?
        } else if self.at_return() {
            SqlStatement::Return(self.return_statement()?)
        } else if self.at_copy_descriptor() {
            self.copy_descriptor()?
        } else if self.at_pipe_row() {
            self.pipe_row()?
        } else if self.at_locator_statement() {
            self.locator_statement()?
        } else if self.at_savepoint_statement() {
            self.savepoint_statement()?
        } else {
            return Ok(None);
        };
        self.end()?;
        Ok(Some(stmt))
    }

    /// Whether a `<merge statement>` begins here. It does at MERGE, then
    /// INTO, or WITH [ISO/IEC 9075-14:2006 draft §14.5].
    fn at_merge(&self) -> bool {
        let Tok::Identifier(word) = self.peek() else { return false };
        word == MERGE && (self.next_is_kw(kw::INTO) || self.next_is_kw(kw::WITH))
    }

    /// Whether a `<truncate table statement>` begins here. It does at
    /// TRUNCATE, then TABLE.
    fn at_truncate(&self) -> bool {
        let Tok::Identifier(word) = self.peek() else { return false };
        word == TRUNCATE && self.next_is_kw(kw::TABLE)
    }

    /// [ISO/IEC 9075-2:2023 §14.10] TRUNCATE TABLE `<target table>`
    ///     \[`<identity column restart option>`\], CONTINUE IDENTITY if none
    ///     is written \[SR5\].
    fn truncate_statement(&mut self) -> Result<SqlStatement> {
        self.advance();
        self.expect_kw(kw::TABLE)?;
        let (table, only) = self.target_table()?;
        let restart = self.accept_word(RESTART);
        if restart || self.accept_kw(kw::CONTINUE) {
            self.expect_kw(kw::IDENTITY)?;
        }
        Ok(SqlStatement::Truncate { table, only, restart })
    }

    /// [X3.135-1986 §8.11, §8.12] UPDATE `<table name>` SET `<set clause>` \[{,`<set clause>`}...\]
    ///     {WHERE CURRENT OF `<cursor name>` | \[WHERE `<search condition>`\]};
    ///     [ISO/IEC 9075-14:2006 draft §14.6, §14.7] UPDATE \[WITH `<XML
    ///     lexically scoped options>`\] `<target table>`, of no dynamic cursor.
    pub(super) fn update_statement(&mut self) -> Result<SqlStatement> {
        self.expect_kw(kw::UPDATE)?;
        // [ISO/IEC 9075:1992 §17.20] a <preparable dynamic update statement:
        // positioned> of no table.
        if self.dynamic.is_some() && self.is_kw(kw::SET) {
            let set = self.set_clause_list()?;
            let (table, cursor) = self.preparable_positioned()?;
            return Ok(SqlStatement::UpdatePositioned { table, only: false, set, cursor, xml: None });
        }
        let xml = self.with_scoped_options()?.map(Box::new);
        let (table, only) = self.target_table()?;
        let portion = self.for_portion()?;
        let set = self.set_clause_list()?;
        if !self.accept_kw(kw::WHERE) {
            return Ok(SqlStatement::UpdateSearched { table, only, portion, set, where_clause: None, xml });
        }
        if portion.is_none() && self.accept_kw(kw::CURRENT) {
            self.expect_kw(kw::OF)?;
            // [ISO/IEC 9075-14:2006 draft §14.6] XML options are written
            // only with a <cursor name>, since §14 does not modify the
            // dynamic statement.
            let dynamic = if xml.is_none() { self.dynamic_current_of()? } else { None };
            if let Some(cursor) = dynamic {
                return Ok(SqlStatement::Dynamic(Box::new(DynamicStatement::UpdatePositioned { table, only, set, cursor })));
            }
            let at = self.here();
            return Ok(SqlStatement::UpdatePositioned { table, only, set, cursor: (self.identifier()?, at), xml });
        }
        Ok(SqlStatement::UpdateSearched { table, only, portion, set, where_clause: Some(self.search_condition()?), xml })
    }

    /// [ISO/IEC 9075-2:2023 §14.8] `<target table>` ::= `<table name>` |
    /// ONLY ( `<table name>` ). It gives the table, and whether ONLY was written.
    pub(super) fn target_table(&mut self) -> Result<(TableName, bool)> {
        if self.is_kw(kw::ONLY) && matches!(self.peek_at(1), Tok::Delimiter(delim::LEFT_PAREN)) {
            self.advance();
            self.expect_delim(delim::LEFT_PAREN)?;
            let table = self.table_name()?;
            self.expect_delim(delim::RIGHT_PAREN)?;
            return Ok((table, true));
        }
        Ok((self.table_name()?, false))
    }

    /// SET `<set clause>` \[{, `<set clause>`}...\]
    pub(super) fn set_clause_list(&mut self) -> Result<Vec<SetClause>> {
        self.expect_kw(kw::SET)?;
        let mut set = vec![self.set_clause()?];
        while self.accept_delim(delim::COMMA) {
            set.push(self.set_clause()?);
        }
        Ok(set)
    }

    /// [X3.135-1986 §8.11, §8.12] `<set clause>` ::= `<object column>` =
    /// `<update source>`, which is `<value expression>` | NULL | DEFAULT
    /// [ISO/IEC 9075:1992 §13.9]; `<object column>` ::= `<column name>`;
    /// [ISO/IEC 9075-2:2023 §14.15] `<update target>` ::= `<object column>`
    /// \[`[` `<simple value specification>` `]`\].
    fn set_clause(&mut self) -> Result<SetClause> {
        let at = self.here();
        let column = self.identifier()?;
        // [ISO/IEC 9075-2:2023 §14.15] A <mutated set clause> gives the
        // attributes the source is put in, by their mutators [SR7].
        let mut attributes = Vec::new();
        while self.accept_delim(delim::PERIOD) {
            attributes.push(self.identifier()?);
        }
        let element = if attributes.is_empty() && self.accept_delim(delim::LEFT_BRACKET) {
            let index = ValueExpression::Value(self.value_specification()?);
            self.expect_delim(delim::RIGHT_BRACKET)?;
            Some(index)
        } else {
            None
        };
        self.expect_delim(delim::EQUALS)?;
        let value = if self.accept_kw(kw::NULL) {
            UpdateSource::Null
        } else if self.accept_kw(kw::DEFAULT) {
            UpdateSource::Default
        } else {
            UpdateSource::Value(self.value_expression()?)
        };
        Ok(SetClause { column, attributes, element, value, at })
    }
}

// Unit tests of where EXPLAIN's query begins, and of whether ANALYZE is
// read (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex;

    /// Where the query of `sql`, a direct statement, begins, and whether
    /// ANALYZE is read, if it is EXPLAIN's.
    fn of(sql: &str) -> Option<(usize, bool)> {
        explained(lex(sql).unwrap().iter().map(|t| &t.tok))
    }

    /// Verifies: [EXTENSION] RULES.md D376, R-TEST-8. EXPLAIN is read before
    /// a query's first token, and EXPLAIN ANALYZE before one, of a
    /// parenthesis one that begins a query too. In the MC/DC of `analyze &&
    /// begins_query(third) && (!parenthesis || begins_query(fourth))`, the
    /// first two rows against the third show `analyze`. The first against
    /// the fourth shows `begins_query(third)`. The fifth against the sixth
    /// shows `parenthesis`, `begins_query(fourth)` false in both. The sixth
    /// against the seventh shows `begins_query(fourth)`.
    #[test]
    fn analyze_is_read_right_after_explain_before_a_query() {
        assert_eq!(of("EXPLAIN ANALYZE SELECT 1 FROM T"), Some((2, true)));
        assert_eq!(of("EXPLAIN ANALYZE VALUES (1)"), Some((2, true)));
        assert_eq!(of("EXPLAIN ANALYSE SELECT 1 FROM T"), None);
        assert_eq!(of("EXPLAIN ANALYZE T"), None);
        assert_eq!(of("EXPLAIN ANALYZE SELECT A FROM T"), Some((2, true)));
        assert_eq!(of("EXPLAIN ANALYZE (A) CROSS JOIN T"), None);
        assert_eq!(of("EXPLAIN ANALYZE (SELECT A FROM T)"), Some((2, true)));
        assert_eq!(of("EXPLAIN SELECT A FROM ANALYZE"), Some((1, false)));
        assert_eq!(of("EXPLAIN (VALUES 1)"), Some((1, false)));
        assert_eq!(of("ANALYZE SELECT 1 FROM T"), None);
        assert_eq!(of("SELECT 1 FROM T"), None);
        assert_eq!(of("EXPLAIN"), None);
    }

    /// Verifies: [EXTENSION] RULES.md D622, R-TEST-8. EXPLAIN ANALYZE is
    /// read before a data change's first tokens. In the MC/DC of `merge ||
    /// begins_change's reserved word`, MERGE INTO against MERGE T shows
    /// `merge`, and INSERT against a name shows the reserved word. In that of
    /// `analyze && (query || change)`, the change rows against EXPLAIN
    /// ANALYSE INSERT show `analyze`.
    #[test]
    fn analyze_is_read_before_a_data_change() {
        for sql in ["EXPLAIN ANALYZE INSERT INTO T VALUES (1)", "EXPLAIN ANALYZE UPDATE T SET A = 1", "EXPLAIN ANALYZE DELETE FROM T"] {
            assert_eq!(of(sql), Some((2, true)), "{sql}");
        }
        assert_eq!(of("EXPLAIN ANALYZE MERGE INTO T USING U ON T.A = U.A WHEN MATCHED THEN DELETE"), Some((2, true)));
        assert_eq!(of("EXPLAIN ANALYZE MERGE T"), None);
        assert_eq!(of("EXPLAIN ANALYZE T"), None);
        assert_eq!(of("EXPLAIN ANALYSE INSERT INTO T VALUES (1)"), None);
    }

    /// Verifies: [EXTENSION] RULES.md D980, R-TEST-8. EXPLAIN alone is read
    /// before a data change's first tokens, as before a query's. In the MC/DC
    /// of `begins_query(second) || begins_change(second, third)`, SELECT
    /// against T shows the first, and each data change against T the second.
    #[test]
    fn explain_is_read_before_a_data_change() {
        assert_eq!(of("EXPLAIN SELECT A FROM T"), Some((1, false)));
        for sql in [
            "EXPLAIN INSERT INTO T VALUES (1)",
            "EXPLAIN UPDATE T SET A = 1",
            "EXPLAIN DELETE FROM T",
            "EXPLAIN MERGE INTO T USING U ON T.A = U.A WHEN MATCHED THEN DELETE",
        ] {
            assert_eq!(of(sql), Some((1, false)), "{sql}");
        }
        assert_eq!(of("EXPLAIN T"), None);
        assert_eq!(of("EXPLAIN MERGE T"), None);
    }
}
