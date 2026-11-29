//! [ISO/IEC 9075-2:2023 §8.6] The `<similar predicate>` "CM SIMILAR TO SP
//! ESCAPE EC", as a function of BOOLEAN that `Cond::Value` judges, called
//! with CM, SP and EC, or CM and SP of no escape. Its pattern is read and
//! matched by `regex/similar.rs` (RULES.md D1446). A match value may be a
//! character large object, read a chunk at a time and never held whole
//! (RULES.md D79).
//!
//! The binder makes each call its own function, so each keeps the last
//! pattern it compiled, one from a column compiled again each time it
//! changes, as LIKE_REGEX's.

use std::sync::{Arc, Mutex};

use super::super::ScalarFunction;
use super::super::strings::text;
use super::subject::short;
use crate::error::{Code, Result, SqlError, fail};
use crate::params::ParameterType;
use crate::regex::{LobText, Similar};
use crate::value::{DataType, Value};

/// [ISO/IEC 9075-2:2023 §8.6] SIMILAR, no key word of SQL-92.
pub const SIMILAR: &str = "SIMILAR";

/// A pattern and an escape, and what they compile to.
type Compiled = (String, Option<String>, Arc<Similar>);

/// CM SIMILAR TO SP \[ESCAPE EC\], under a collation of PAD SPACE if
/// `pad`.
pub struct SimilarTo {
    pad: bool,
    last: Mutex<Option<Compiled>>,
}

impl SimilarTo {
    /// The predicate under a collation that pads with spaces if `pad`
    /// \[GR8\].
    pub fn new(pad: bool) -> SimilarTo {
        SimilarTo { pad, last: Mutex::new(None) }
    }

    /// `pattern` read with `escape`, kept from the last call if they were
    /// the same.
    fn compiled(&self, pattern: &str, escape: Option<&str>) -> Result<Arc<Similar>> {
        let poisoned = |_| SqlError::new(Code::Api, "[DESIGN] a SIMILAR pattern compiled was left poisoned by a panic");
        {
            let last = self.last.lock().map_err(poisoned)?;
            if let Some((.., similar)) = last.as_ref().filter(|(p, e, _)| p == pattern && e.as_deref() == escape) {
                return Ok(Arc::clone(similar));
            }
        }
        let similar = Arc::new(Similar::new(pattern, escape, self.pad)?);
        *self.last.lock().map_err(poisoned)? = Some((pattern.to_owned(), escape.map(str::to_owned), Arc::clone(&similar)));
        Ok(similar)
    }
}

impl ScalarFunction for SimilarTo {
    fn name(&self) -> &str {
        SIMILAR
    }
    /// \[SR1\] Of character strings; BOOLEAN.
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        if !matches!(args, [_, _] | [_, _, _]) {
            return fail(Code::Api, "[DESIGN] SIMILAR takes a value, a pattern and an escape if one is written");
        }
        if let Some(t) = args.iter().find(|t| !t.is_character()) {
            return fail(Code::SyntaxRule, format!("[ISO/IEC 9075-2:2023 §8.6 SR1] an operand of SIMILAR is a character string, not {t}"));
        }
        Ok(DataType::Boolean)
    }
    /// [ISO/IEC 9075-2:2023 §20.7 GR5a xxv] CHARACTER VARYING.
    fn parameter_type(&self, _position: usize, _args: &[Option<DataType>]) -> Option<ParameterType> {
        Some(ParameterType::Varying)
    }
    /// \[GR2, GR3\] The pattern judged first, with its escape, whatever
    /// the value; \[GR4\] Unknown if an operand is null; else whether
    /// the value is similar \[GR8\], a character large object read a chunk
    /// at a time.
    fn call(&self, args: &[Value]) -> Result<Value> {
        let (value, pattern, escape) = match args {
            [value, pattern] => (value, pattern, None),
            [value, pattern, escape] => (value, pattern, Some(escape)),
            _ => return fail(Code::Api, "[DESIGN] SIMILAR takes a value, a pattern and an escape if one is written"),
        };
        let Some(pattern) = short(pattern)? else { return Ok(Value::Null) };
        let escape = match escape.map(short).transpose()? {
            Some(None) => return Ok(Value::Null),
            Some(Some(e)) => Some(e),
            None => None,
        };
        let similar = self.compiled(&pattern, escape.as_deref())?;
        let matched = match value {
            Value::Null => return Ok(Value::Null),
            Value::Lob(lob) => similar.is_match_in(&LobText::new(lob)?)?,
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
            | Value::Xml(_) => similar.is_match(text(value)?.unwrap_or_default())?,
        };
        Ok(Value::Bool(matched))
    }
}
