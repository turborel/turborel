//! [ISO/IEC 9075-2:2023 §6.33 SR9, GR7] `<fold>`, UPPER and LOWER, which
//! fold every character that has a case in the one character set, SQL_TEXT,
//! to its upper or its lower case \[GR7d\] (RULES.md D1448). SQL-92 folded
//! the simple Latin letters alone [ISO/IEC 9075:1992 §6.7 GR2c], and the
//! newer edition prevails.
//!
//! A character's case is its full case mapping of Unicode 13.0, the
//! simple mapping of `UnicodeData.txt` or the unconditional one of
//! `SpecialCasing.txt`, those a context or a language governs left out, as
//! the table the XQuery functions read holds them
//! (`xquery/library/unicode.rs`). So `é` is `É`, `ß` is `SS` and `İ` is
//! `i` and a combining dot above.
//!
//! The result is of its string's type \[SR9\], and a fold may make more
//! characters than that type holds. A call the binder binds is its own
//! function, bound to that declared type (`ScalarFunction::typed`), which
//! cuts the folded string to its length with the warning 01004 if what is
//! cut is not all spaces \[GR7g\], as CAST cuts one [§6.13 GR10]. GR7e,
//! which normalizes the fold of a normalized string of UTF8, UTF16 or
//! UTF32, does not apply, as SQL_TEXT is none of them.

use std::sync::{Arc, Mutex};

use super::super::lobs::ops::fold;
use super::super::over_vectors::{Lengths, folded};
use super::super::{Arg, ScalarFunction, ScalarRef};
use super::shapes::large;
use super::{character, text};
use crate::error::{Code, Result, fail};
use crate::json::Warned;
use crate::lexer::kw;
use crate::storage::Column;
use crate::sync::lock_builtin;
use crate::value::lob::{LobKind, TempLobs};
use crate::value::{DataType, Value, cast_warned};
use crate::xquery::library::unicode::{Map, Table};

/// \[GR7d\] `s` with each character that has a case in upper case if
/// `upper`, else in lower case, by its full case mapping (RULES.md D1448). A
/// character of ASCII maps within ASCII, so a string of ASCII alone folds
/// a byte at a time, as long as it was.
///
/// # Errors
///
/// SQLCODE -916 if the Unicode table is damaged.
pub(crate) fn folded_text(s: &str, upper: bool) -> Result<String> {
    let ascii = |c: char| if upper { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
    if s.is_ascii() {
        return Ok(s.chars().map(ascii).collect());
    }
    let (table, map) = (Table::read()?, if upper { Map::Upper } else { Map::Lower });
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(ascii(c));
            continue;
        }
        match table.mapped(c, map) {
            Some(parts) => out.extend(parts),
            None => out.push(c),
        }
    }
    Ok(out)
}

/// Whether `made`, the fold of `source`, has as many octets and as many
/// characters, so it fits any type `source` fits; a null has.
fn as_long(source: &Value, made: &Value) -> bool {
    if let (Value::Char(a), Value::Char(b)) = (source, made) {
        return a.len() == b.len() && a.chars().count() == b.chars().count();
    }
    if let (Value::Lob(a), Value::Lob(b)) = (source, made) {
        return a.octets() == b.octets() && a.chars() == b.chars();
    }
    true
}

/// [§6.33] `<fold>`, UPPER or LOWER, of a character string or a character
/// large object.
pub(super) struct Fold {
    /// UPPER, else LOWER.
    upper: bool,
    /// \[GR7c\] The declared type of its result, of a call bound to one;
    /// none of the function registered, which cuts nothing.
    declared: Option<DataType>,
    /// The folds bound to each declared type a call was bound to, one of
    /// each, so two calls of one type are one function, as a select list
    /// and its ORDER BY match calls; as many as the database's
    /// string types.
    bound: Mutex<Vec<(DataType, ScalarRef)>>,
}

impl Fold {
    /// UPPER if `upper`, else LOWER, as registered.
    pub(super) fn new(upper: bool) -> Fold {
        Fold { upper, declared: None, bound: Mutex::default() }
    }

    /// \[GR7d\] The fold of `s`, its length whatever it comes to.
    fn folded(&self, s: &Value, temp: Option<&dyn TempLobs>) -> Result<Value> {
        if let Value::Lob(l) = s {
            return Ok(Value::Lob(fold(l, self.upper, temp)?));
        }
        Ok(text(s)?.map(|t| folded_text(t, self.upper)).transpose()?.map_or(Value::Null, |f| Value::Char(f.into())))
    }
}

impl ScalarFunction for Fold {
    fn name(&self) -> &'static str {
        if self.upper { kw::UPPER } else { kw::LOWER }
    }
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        let [s] = args else { return fail(Code::Api, "[DESIGN] UPPER and LOWER take one string") };
        // [SR9] the string's type.
        if !large(s).is_some_and(|l| l.kind == LobKind::Character) {
            character(self.name(), s)?;
        }
        Ok(s.clone())
    }
    /// [GR7c, GR7g] The fold bound to the type of its string, its result's
    /// declared type, one made the first time and the same one after.
    fn typed(&self, args: &[DataType]) -> Option<ScalarRef> {
        let ([s], None) = (args, &self.declared) else { return None };
        let mut bound = lock_builtin(&self.bound);
        if let Some((_, f)) = bound.iter().find(|(t, _)| t == s) {
            return Some(f.clone());
        }
        let f = ScalarRef(Arc::new(Fold { upper: self.upper, declared: Some(s.clone()), bound: Mutex::default() }));
        bound.push((s.clone(), f.clone()));
        Some(f)
    }
    /// \[DESIGN\] (RULES.md D1509) The type of the string it is bound to,
    /// if it is.
    fn typed_by(&self) -> Option<Vec<DataType>> {
        self.declared.clone().map(|t| vec![t])
    }
    /// \[EXTENSION\] Of a character string not a large object, whose fold
    /// raises no exception condition, cut or not (RULES.md D92).
    fn index_safe(&self, args: &[crate::index::expression::KeyArgument<'_>]) -> bool {
        let [one] = args else { return false };
        one.data_type.is_some_and(|t| t.is_character() && !t.is_lob())
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_with(args, None)
    }
    /// \[GR7\] Of a character large object, one made a chunk at a time, kept
    /// in `temp` past one; cut to the declared type, the warning dropped.
    fn call_with(&self, args: &[Value], temp: Option<&dyn TempLobs>) -> Result<Value> {
        self.call_warned(args, temp).map(|(v, _)| v)
    }
    /// \[GR7g\] The fold, as long as its source, or fitted to the declared
    /// type as CAST fits a string to it, cut to its length, with the
    /// warning 01004 if what is cut is not all spaces, or padded with
    /// spaces to a fixed length.
    fn call_warned(&self, args: &[Value], temp: Option<&dyn TempLobs>) -> Result<Warned> {
        let [s] = args else { return fail(Code::Api, "[DESIGN] UPPER and LOWER take one string") };
        let made = self.folded(s, temp)?;
        let Some(declared) = &self.declared else { return Ok((made, None)) };
        if as_long(s, &made) {
            return Ok((made, None));
        }
        cast_warned(made, declared)
    }
    /// \[GR7g\] A fold bound to a declared type may cut, and warn.
    fn warns(&self) -> bool {
        self.declared.is_some()
    }
    /// \[DESIGN\] (RULES.md D363) Of a vector of character strings, its
    /// text folded whole (`over_vectors::folded`); none, so each row is
    /// called, if the fold is bound to a declared type and a string's
    /// length changed, which the call fits to that type.
    fn eval_batch(&self, args: &[Arg<'_>], _rows: usize) -> Option<Result<Column>> {
        let [Arg::Column(Column::Texts(texts))] = args else { return None };
        let lengths = if self.declared.is_some() { Lengths::Kept } else { Lengths::Any };
        folded(texts, self.upper, lengths).map(|t| Ok(Column::Texts(t)))
    }
}

#[cfg(test)]
mod tests;
