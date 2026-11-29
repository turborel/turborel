//! [ISO/IEC 9075-2:2023 §8.6, §8.12] The `<similar predicate>` and the
//! `<normalized predicate>` after their first `<row value predicand>`, of
//! a WHERE clause or a simple CASE's `<when operand>` [§6.12 SR2f ii]
//! alike. SIMILAR, NORMALIZED and the `<normal form>`s are no key words
//! of SQL-92, so a column may be named so (RULES.md D1446): SIMILAR is the
//! predicate's only before TO, and a normal form only between IS \[NOT\]
//! and NORMALIZED.

use super::super::Parser;
use crate::ast::{Predicate, RowValue};
use crate::error::Result;
use crate::functions::{LIKE_REGEX, MEMBER, NORMALIZED, SIMILAR, SUBMULTISET, normal_form};
use crate::lexer::{Tok, kw};
use crate::xquery::library::Form;

impl Parser {
    /// Whether the word `name` next, no key word of SQL-92, makes what is
    /// before it a predicate's first part: LIKE_REGEX [§8.7]; SIMILAR
    /// before TO [§8.6]; or MEMBER or SUBMULTISET before OF or an operand
    /// [§8.16, §8.17].
    pub(super) fn at_word_operator(&self, name: &str) -> bool {
        if name == SIMILAR {
            return matches!(self.peek_at(1), Tok::KeyWord(kw::TO));
        }
        name == LIKE_REGEX || ((name == MEMBER || name == SUBMULTISET) && self.operand_after())
    }

    /// Whether the `<normalized predicate part 2>` goes on at the `n`th
    /// token from here, after its IS \[NOT\]: NORMALIZED, or a `<normal
    /// form>` before it.
    pub(super) fn at_normalized(&self, n: usize) -> bool {
        let word = |at: usize| if let Tok::Identifier(w) = self.peek_at(at) { Some(w.as_str()) } else { None };
        let form = word(n).and_then(normal_form).is_some();
        word(n) == Some(NORMALIZED) || (form && word(n.saturating_add(1)) == Some(NORMALIZED))
    }

    /// The rest of a `<normalized predicate part 2>` after IS \[NOT\], if
    /// it is one: \[`<normal form>`\] NORMALIZED, taken, and the form, NFC
    /// if none is written \[SR2b\].
    pub(super) fn normalized(&mut self) -> Result<Option<Form>> {
        if !self.at_normalized(0) {
            return Ok(None);
        }
        let mut form = Form::Nfc;
        if let Tok::Identifier(word) = self.peek()
            && let Some(written) = normal_form(word)
        {
            form = written;
            self.advance();
        }
        self.expect_word(NORMALIZED)?;
        Ok(Some(form))
    }

    /// [ISO/IEC 9075-2:2023 §8.6] The rest of a `<similar predicate>`,
    /// after \[NOT\] SIMILAR: TO `<similar pattern>` \[ESCAPE `<escape
    /// character>`\], and the value matched, of one value \[SR1\].
    pub(super) fn similar(&mut self, mut values: RowValue, not: bool) -> Result<Predicate> {
        let (Some(value), None) = (values.pop(), values.pop()) else {
            return Err(self.rule("[ISO/IEC 9075-2:2023 §8.6 SR1] the value SIMILAR matches is one value, not a row"));
        };
        self.expect_kw(kw::TO)?;
        let pattern = Box::new(self.common_value_expression()?);
        let escape = if self.accept_kw(kw::ESCAPE) { Some(Box::new(self.common_value_expression()?)) } else { None };
        Ok(Predicate::Similar { value: Box::new(value), pattern, escape, not })
    }
}
