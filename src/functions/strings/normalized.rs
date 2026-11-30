//! [ISO/IEC 9075-2:2023 §8.12] The `<normalized predicate>` "CVE IS NF
//! NORMALIZED", as a function of BOOLEAN that `Cond::Value` judges, of
//! the normalization form NF. A value is in a form if normalizing it to
//! the form gives it back, by the Unicode Normalization Algorithm of
//! Unicode 13.0 that XQuery's fn:normalize-unicode runs
//! (`xquery/library/normalize.rs`), so the two agree (RULES.md D1446).
//!
//! A character large object is read whole, as normalization is of a
//! whole string, so one longer than a chunk is beyond Turborel's limits
//! (RULES.md D18, D79).

use super::super::ScalarFunction;
use super::text;
use crate::error::{Code, Result, SqlError, fail};
use crate::params::ParameterType;
use crate::value::lob::{CHUNK_OCTETS, broken};
use crate::value::{DataType, Value};
use crate::xquery::library::{Form, normalized};

/// [ISO/IEC 9075-2:2023 §8.12] NORMALIZED, no key word of SQL-92.
pub const NORMALIZED: &str = "NORMALIZED";

/// [ISO/IEC 9075-2:2023 §6.33] The `<normal form>`s, no key words of
/// SQL-92, each with the form it names.
const NORMAL_FORMS: [(&str, Form); 4] = [("NFC", Form::Nfc), ("NFD", Form::Nfd), ("NFKC", Form::Nfkc), ("NFKD", Form::Nfkd)];

/// The form the `<normal form>` `word` names; none if it is none.
pub fn normal_form(word: &str) -> Option<Form> {
    NORMAL_FORMS.iter().find(|(name, _)| *name == word).map(|(_, form)| *form)
}

/// CVE IS NF NORMALIZED, of the form NF.
pub struct IsNormalized {
    form: Form,
}

impl IsNormalized {
    /// The predicate of the form `form`.
    pub fn new(form: Form) -> IsNormalized {
        IsNormalized { form }
    }

    /// Whether `s` is in the form \[GR1b\]. A string of ASCII alone is in
    /// every form, as no character of ASCII has a decomposition or
    /// composes with another, so it needs no table.
    fn holds(&self, s: &str) -> Result<bool> {
        if s.is_ascii() {
            return Ok(true);
        }
        Ok(normalized(s, self.form)? == s)
    }
}

impl ScalarFunction for IsNormalized {
    fn name(&self) -> &str {
        NORMALIZED
    }
    /// \[SR1\] Of a character string; BOOLEAN.
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        let [t] = args else { return fail(Code::Api, "[DESIGN] IS NORMALIZED takes one value") };
        if !t.is_character() {
            return fail(
                Code::SyntaxRule,
                format!("[ISO/IEC 9075-2:2023 §8.12 SR1] the value IS NORMALIZED tests is a character string, not {t}"),
            );
        }
        Ok(DataType::Boolean)
    }
    /// \[DESIGN\] CHARACTER VARYING, as of the other predicates of
    /// strings [ISO/IEC 9075-2:2023 §20.7 GR5a xxv].
    fn parameter_type(&self, _position: usize, _args: &[Option<DataType>]) -> Option<ParameterType> {
        Some(ParameterType::Varying)
    }
    /// \[GR1\] Unknown of the null value; else whether the value is in
    /// the form.
    fn call(&self, args: &[Value]) -> Result<Value> {
        let [value] = args else { return fail(Code::Api, "[DESIGN] IS NORMALIZED takes one value") };
        let held = match value {
            Value::Null => return Ok(Value::Null),
            Value::Lob(lob) => {
                let most = u64::try_from(CHUNK_OCTETS).unwrap_or(u64::MAX);
                let Some(octets) = lob.bounded(most)? else {
                    return Err(SqlError::new(
                        Code::Unsupported,
                        format!("[DESIGN] IS NORMALIZED of a large object of more than {CHUNK_OCTETS} octets is beyond Turborel's limits"),
                    ));
                };
                return String::from_utf8(octets)
                    .map_err(|_| broken("a character large object's octets are not UTF-8"))
                    .and_then(|s| self.holds(&s))
                    .map(Value::Bool);
            }
            Value::Char(_)
            | Value::Exact(_)
            | Value::Approx(_)
            | Value::DecFloat(_)
            | Value::Binary(_)
            | Value::Bool(_)
            | Value::Datetime(_)
            | Value::Interval(_)
            | Value::Array(_)
            | Value::Multiset(_)
            | Value::Structured(_)
            | Value::Reference(_)
            | Value::Row(_)
            | Value::Json(_)
            | Value::Extension(_)
            | Value::Xml(_) => text(value)?.unwrap_or_default(),
        };
        self.holds(held).map(Value::Bool)
    }
}
