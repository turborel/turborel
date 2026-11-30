//! [ISO/IEC 9075-2:2023 §7.6] `<data change delta table>` ::= `<result
//! option>` TABLE ( `<data change statement>` ) (RULES.md D174).

use super::Parser;
use super::data_statements::MERGE;
use crate::ast::{DeltaResult, DeltaRows, DeltaTable, SqlStatement, TableReference};
use crate::error::Result;
use crate::lexer::{Tok, Token, delim, kw};

/// The `<result option>` `tok` is, if it is one.
fn result_option(tok: &Tok) -> Option<DeltaResult> {
    let Tok::Identifier(w) = tok else { return None };
    match w.as_str() {
        "OLD" => Some(DeltaResult::Old),
        "NEW" => Some(DeltaResult::New),
        "FINAL" => Some(DeltaResult::Final),
        _ => None,
    }
}

/// The place in `toks`, from `from`, at a left parenthesis, of the right
/// parenthesis that closes it, if one does.
fn closing(toks: &[Token], from: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (k, t) in toks.iter().enumerate().skip(from) {
        depth = deepened(depth, &t.tok);
        if depth == 0 {
            return Some(k);
        }
    }
    None
}

/// The depth of parentheses after `tok`, at `depth` before it.
fn deepened(depth: usize, tok: &Tok) -> usize {
    if *tok == Tok::Delimiter(delim::LEFT_PAREN) {
        depth.saturating_add(1)
    } else if *tok == Tok::Delimiter(delim::RIGHT_PAREN) {
        depth.saturating_sub(1)
    } else {
        depth
    }
}

impl Parser {
    /// [ISO/IEC 9075-2:2023 §7.6] A `<data change delta table>` and its
    /// `<correlation name>` and `<derived column list>`, if one begins here.
    pub(super) fn delta_table(&mut self) -> Result<Option<TableReference>> {
        let Some(result) = result_option(self.peek()) else { return Ok(None) };
        if !self.next_is_kw(kw::TABLE) || *self.peek_at(2) != Tok::Delimiter(delim::LEFT_PAREN) {
            return Ok(None);
        }
        let at = self.here();
        self.advance();
        self.advance();
        let Some(close) = closing(&self.toks, self.pos) else {
            return Err(self.syntax("[ISO/IEC 9075-2:2023 §7.6] expected ) after the <data change statement>"));
        };
        self.advance();
        let statement = Box::new(self.nested(|p| p.change_until(close))?);
        self.expect_delim(delim::RIGHT_PAREN)?;
        let correlation = self.correlation()?;
        let columns = if correlation.is_some() { self.derived_columns()? } else { None };
        let rows = DeltaRows::default();
        Ok(Some(TableReference::Delta(Box::new(DeltaTable { result, statement, correlation, columns, at, rows }))))
    }

    /// The `<data change statement>` from here to the token at `end`, read
    /// as a statement of its own. It is INSERT, UPDATE, DELETE or MERGE.
    fn change_until(&mut self, end: usize) -> Result<SqlStatement> {
        // The tokens before the statement stay, so each token keeps its place
        // and a `?` is numbered by all those before it in the text.
        let inner: Vec<Token> = self.toks.get(..end).unwrap_or_default().iter().cloned().chain([self.end.clone()]).collect();
        let outer = std::mem::replace(&mut self.toks, inner);
        let (pos, questions) = (self.pos, self.questions);
        // What was read is kept by the place of its token, and the token
        // after the statement here is its end. A statement that rewrites its
        // tokens moves the places after the rewrite, so the count of `?`s
        // is taken back too.
        let values = std::mem::take(&mut self.read_values);
        let read = self.data_change();
        self.read_values = values;
        self.questions = questions;
        self.toks = outer;
        self.pos = if read.is_ok() { end } else { pos };
        read
    }

    /// A `<data change statement>` read whole from here.
    fn data_change(&mut self) -> Result<SqlStatement> {
        let statement = if self.is_kw(kw::INSERT) {
            SqlStatement::Insert(self.insert_statement()?)
        } else if self.is_kw(kw::UPDATE) {
            self.update_statement()?
        } else if self.is_kw(kw::DELETE) {
            self.delete_statement()?
        } else if matches!(self.peek(), Tok::Identifier(w) if w == MERGE) {
            self.merge_statement()?
        } else {
            return Err(self.syntax("[ISO/IEC 9075-2:2023 §7.6] expected a <data change statement>: INSERT, UPDATE, DELETE or MERGE"));
        };
        if *self.peek() != Tok::End {
            return Err(self.syntax("[ISO/IEC 9075-2:2023 §7.6] expected the end of the <data change statement>"));
        }
        Ok(statement)
    }
}
