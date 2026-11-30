//! [ISO/IEC 9075-2:2023 §8.6, §8.12] The `<similar predicate>` and the
//! `<normalized predicate>`, bound as BOOLEAN functions `Cond::Value`
//! judges (`functions/regex/similar.rs`, `functions/strings/normalized.rs`),
//! NOT of each its NOT [§8.6 SR2, §8.12 SR3].

use std::sync::Arc;

use super::super::{Binder, Scope, rule};
use super::negated;
use crate::ast::{RowValue, ValueExpression};
use crate::error::Result;
use crate::functions::{IsNormalized, ScalarRef, SimilarTo};
use crate::logical::{Cond, Expr};
use crate::params::ParameterType;
use crate::value::collation::Pad;
use crate::xquery::library::Form;

impl Binder<'_> {
    /// [ISO/IEC 9075-2:2023 §8.6] "CM SIMILAR TO SP ESCAPE EC": its
    /// operands character strings \[SR1\], each `?` CHARACTER VARYING
    /// [§20.7 GR5a xxv], under the collation of the three \[SR4\]. The
    /// collations it may be under (IA061) are those that compare each
    /// character as itself, UCS_BASIC and SQL_TEXT of either pad
    /// characteristic, as a range of a pattern is of code points.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if an operand is no character string, or the
    /// collation is another.
    pub(super) fn similar(
        &self,
        [value, pattern]: [&ValueExpression; 2],
        escape: Option<&ValueExpression>,
        not: bool,
        scope: Scope<'_>,
    ) -> Result<Cond> {
        let mut bound = Vec::new();
        for (what, v) in [("value", Some(value)), ("<similar pattern>", Some(pattern)), ("<escape character>", escape)] {
            let Some(v) = v else { continue };
            let (e, t) = self.typed(v, ParameterType::Varying, scope)?;
            if !t.is_character() {
                return Err(rule(format!("[ISO/IEC 9075-2:2023 §8.6 SR1] the {what} of SIMILAR is a character string, not {t}")));
            }
            bound.push(e);
        }
        let operands = [Some(value), Some(pattern), escape].into_iter().flatten().map(|v| self.derived(v)).collect::<Result<Vec<_>>>()?;
        // [GR8] A value equals one with spaces added under PAD SPACE, the
        // default's pad.
        let pad = match self.collation_of(&operands)? {
            None => true,
            Some(c) => {
                if !c.is_scalar() {
                    let name = c.collation.name().to_owned();
                    return Err(rule(format!("[ISO/IEC 9075-2:2023 §8.6 SR4] SIMILAR is under UCS_BASIC or SQL_TEXT alone, not {name}")));
                }
                c.pad == Pad::Space
            }
        };
        Ok(negated(Cond::Value(Expr::Call(ScalarRef(Arc::new(SimilarTo::new(pad))), bound)), not))
    }

    /// [ISO/IEC 9075-2:2023 §8.12] "CVE IS NF NORMALIZED" of one value
    /// that is a character string \[SR1\], its `?` CHARACTER VARYING. Its
    /// character set is SQL_TEXT, the one there is, whose characters are
    /// the UCS's and whose form of use is UTF-8, which SR1 takes as UTF8.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 of a row of more values, or a value no character
    /// string.
    pub(super) fn normalized(&self, value: &RowValue, form: Form, not: bool, scope: Scope<'_>) -> Result<Cond> {
        let [v] = value.as_slice() else {
            return Err(rule("[ISO/IEC 9075-2:2023 §8.12 SR1] the value IS NORMALIZED tests is one value, not a row"));
        };
        let (e, t) = self.typed(v, ParameterType::Varying, scope)?;
        if !t.is_character() {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §8.12 SR1] the value IS NORMALIZED tests is a character string, not {t}")));
        }
        Ok(negated(Cond::Value(Expr::Call(ScalarRef(Arc::new(IsNormalized::new(form))), vec![e])), not))
    }
}
