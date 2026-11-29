//! [ISO/IEC 9075-2:2023 §8.7, §6.31, §6.33] What matches an XQuery regular
//! expression (`regex.rs`). The `<regex like predicate>` is here, as a
//! function of BOOLEAN that `Cond::Value` judges. OCCURRENCES_REGEX,
//! POSITION_REGEX and SUBSTRING_REGEX are in `regex/search.rs`,
//! TRANSLATE_REGEX is in `regex/translate.rs`, and the `<similar
//! predicate>` [§8.6] is in `regex/similar.rs`.
//!
//! A subject may be a character large object. It is read a chunk at a time
//! and never held whole (RULES.md D79). SUBSTRING_REGEX and TRANSLATE_REGEX
//! of one give one [§6.33 SR8f i 2, SR12f i].
//!
//! \[DESIGN\] (RULES.md D1291) Over a vector of a dictionary's codes,
//! LIKE_REGEX and TRANSLATE_REGEX are run once of each entry a row reads
//! (`regex/entries.rs`).
//!
//! The binder makes each call its own function, so each keeps the last
//! pattern it compiled, and none is registered. The parser passes what is
//! a key word in the syntax, the units and START, AFTER or ALL, as
//! character literals before the operands, as TRIM passes its
//! specification.

mod entries;
mod search;
mod similar;
mod subject;
mod translate;

use std::sync::{Arc, Mutex};

pub use search::{OCCURRENCES_REGEX, POSITION_REGEX, SUBSTRING_REGEX};
pub use similar::{SIMILAR, SimilarTo};
pub use translate::TRANSLATE_REGEX;

use super::strings::{character, text};
use super::{Arg, ScalarFunction};
use crate::error::{Code, Result, SqlError, fail};
use crate::params::ParameterType;
use crate::regex::{LobText, Regex};
use crate::storage::mask::index;
use crate::storage::{Bools, Column, Mask, Nulls, Texts};
use crate::value::{BIGINT_PRECISION, CharUnits, DataType, Decimal, Spelled, Value};
use subject::short;

/// [ISO/IEC 9075-2:2023 §8.7] LIKE_REGEX, no key word of SQL-92.
pub const LIKE_REGEX: &str = "LIKE_REGEX";
/// [ISO/IEC 9075-2:2023 §8.7] FLAG, no key word of SQL-92, before an
/// `<XQuery option flag>`.
pub const FLAG: &str = "FLAG";
/// [ISO/IEC 9075-2:2023 §6.31] START, no key word of SQL-92. It asks for
/// the position where a match begins.
pub const START: &str = "START";
/// [ISO/IEC 9075-2:2023 §6.31] AFTER, no key word of SQL-92. It asks for
/// the position after a match ends.
pub const AFTER: &str = "AFTER";
/// [ISO/IEC 9075-2:2023 §6.31, §6.33] OCCURRENCE, no key word of SQL-92,
/// before a `<regex occurrence>`.
pub const OCCURRENCE: &str = "OCCURRENCE";
/// [ISO/IEC 9075-2:2023 §6.1] CHARACTERS, no key word of SQL-92, a `<char
/// length units>`.
pub const CHARACTERS: &str = "CHARACTERS";
/// [ISO/IEC 9075-2:2023 §6.1] OCTETS, no key word of SQL-92, a `<char
/// length units>`. It counts octets of the string as UTF-8, its form of
/// use.
pub const OCTETS: &str = "OCTETS";
/// The regular expression functions. Each is a function name before "(",
/// not an identifier.
pub const REGEX_FUNCTIONS: [&str; 4] = [OCCURRENCES_REGEX, POSITION_REGEX, SUBSTRING_REGEX, TRANSLATE_REGEX];

/// [§6.31 SR1] The type of a count or a position. It is exact numeric of
/// the greatest precision, scale 0 (IV137).
const COUNTED: DataType = DataType::Exact { precision: BIGINT_PRECISION, scale: 0, spelled: Spelled::Numeric };

/// A new regular expression function `name`. None if there is no such
/// function.
pub fn regex_function(name: &str) -> Option<Arc<dyn ScalarFunction>> {
    let f: Arc<dyn ScalarFunction> = match name {
        OCCURRENCES_REGEX => Arc::new(search::Occurrences::default()),
        POSITION_REGEX => Arc::new(search::Position::default()),
        SUBSTRING_REGEX => Arc::new(search::Substring::default()),
        TRANSLATE_REGEX => Arc::new(translate::Translate::default()),
        _ => return None,
    };
    Some(f)
}

/// Which argument of the regular expression function `name` is its
/// subject, whose collation is its result's [§6.33 SR8f ii, SR12f ii].
/// None if it gives no string.
pub fn subject_of(name: &str) -> Option<usize> {
    if name == SUBSTRING_REGEX {
        Some(search::SUBSTRING_SUBJECT)
    } else if name == TRANSLATE_REGEX {
        Some(translate::SUBJECT)
    } else {
        None
    }
}

/// A pattern and a flag, and what they compile to.
type Compiled = (String, String, Arc<Regex>);

/// The last pattern a call compiled. So a constant one is compiled once,
/// and one from a column [Feature F847] each time it changes.
#[derive(Default)]
struct Cache {
    last: Mutex<Option<Compiled>>,
}

impl Cache {
    /// `pattern` compiled under `flag`, kept from the last call if it was
    /// the same.
    fn compiled(&self, pattern: &str, flag: &str) -> Result<Arc<Regex>> {
        let poisoned = |_| SqlError::new(Code::Api, "[DESIGN] a regular expression's compiled pattern was left poisoned by a panic");
        {
            let last = self.last.lock().map_err(poisoned)?;
            if let Some((.., regex)) = last.as_ref().filter(|(p, f, _)| p == pattern && f == flag) {
                return Ok(Arc::clone(regex));
            }
        }
        let regex = Arc::new(Regex::new(pattern, flag)?);
        *self.last.lock().map_err(poisoned)? = Some((pattern.to_owned(), flag.to_owned(), Arc::clone(&regex)));
        Ok(regex)
    }
}

/// [§6.31 SR3, SR4; §6.33 SR3] Of the function `name`, each of `strings`
/// a character string and each of `numbers` an exact number of scale 0.
fn operands(name: &str, strings: &[(&str, &DataType)], numbers: &[(&str, &DataType)]) -> Result<()> {
    for (what, t) in strings {
        if !t.is_character() {
            return fail(Code::SyntaxRule, format!("[ISO/IEC 9075-2:2023 §6.31 SR3a] the {what} of {name} is a character string, not {t}"));
        }
    }
    for (what, t) in numbers {
        if !matches!(t, DataType::Exact { scale: 0, .. }) {
            return fail(
                Code::SyntaxRule,
                format!("[ISO/IEC 9075-2:2023 §6.33 SR3] the {what} of {name} is an exact number of scale 0, not {t}"),
            );
        }
    }
    Ok(())
}

/// [ISO/IEC 9075-2:2023 §20.7 GR5a xxxvi, xxxvii] The type of a `?` at
/// `position` of a function whose `strings` are its pattern, flag, subject
/// and replacement and whose `numbers` its start position, occurrence and
/// group. A string is CHARACTER VARYING if another of the strings is not a
/// `?`. A number is NUMERIC(MP).
fn parameter(position: usize, args: &[Option<DataType>], strings: &[usize], numbers: &[usize]) -> Option<ParameterType> {
    if numbers.contains(&position) {
        return Some(ParameterType::Of(COUNTED));
    }
    let typed = strings.iter().any(|i| *i != position && args.get(*i).is_some_and(Option::is_some));
    (strings.contains(&position) && typed).then_some(ParameterType::Varying)
}

/// [§6.33 SR8f i, SR12f i 1] The type of a string cut from, or made as
/// long as, a subject of type `subject`. It is CHARACTER VARYING of the
/// subject's length. Of a character large object it is the subject's own
/// type.
fn as_long_as(name: &str, subject: &DataType) -> Result<DataType> {
    if subject.is_lob() {
        return Ok(subject.clone());
    }
    Ok(DataType::Varying { length: character(name, subject)?, units: CharUnits::Characters })
}

/// `n`, a count or position.
fn counted(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// CVE LIKE_REGEX PAT FLAG FL, called with CVE, PAT and FL.
#[derive(Default)]
pub struct LikeRegex {
    cache: Cache,
}

impl ScalarFunction for LikeRegex {
    fn name(&self) -> &str {
        LIKE_REGEX
    }
    /// \[SR1\] BOOLEAN, of a character string. Its pattern and flag are
    /// character strings too, being `<character value expression>`s.
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        let [value, pattern, flag] = args else { return fail(Code::Api, "[DESIGN] LIKE_REGEX takes a value, a pattern and a flag") };
        for (what, t) in [("value", value), ("pattern", pattern), ("flag", flag)] {
            if !t.is_character() {
                return fail(
                    Code::SyntaxRule,
                    format!("[ISO/IEC 9075-2:2023 §8.7 SR1] the {what} of LIKE_REGEX is a character string, not {t}"),
                );
            }
        }
        Ok(DataType::Boolean)
    }
    /// [ISO/IEC 9075-2:2023 §20.7 GR5a xxxvi] A pattern or flag is
    /// CHARACTER VARYING if the other is not a `?`, and an implicit flag
    /// counts. The value has no type, being no `<regex subject string>`.
    fn parameter_type(&self, position: usize, args: &[Option<DataType>]) -> Option<ParameterType> {
        parameter(position, args, &[1, 2], &[])
    }
    /// \[GR1\] Unknown if any operand is null. Else whether the value
    /// matches [§9.28]. A character large object is read a chunk at a time.
    fn call(&self, args: &[Value]) -> Result<Value> {
        let [value, pattern, flag] = args else { return fail(Code::Api, "[DESIGN] LIKE_REGEX takes a value, a pattern and a flag") };
        let (Some(pattern), Some(flag)) = (short(pattern)?, short(flag)?) else { return Ok(Value::Null) };
        let matched = match value {
            Value::Null => return Ok(Value::Null),
            Value::Lob(lob) => self.cache.compiled(&pattern, &flag)?.is_match_in(&LobText::new(lob)?)?,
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
            | Value::Xml(_) => self.cache.compiled(&pattern, &flag)?.is_match(text(value)?.unwrap_or_default())?,
        };
        Ok(Value::Bool(matched))
    }
    /// \[DESIGN\] (RULES.md D1188, D363) Over a vector of values in
    /// memory, with the pattern and the flag constants. The pattern is
    /// compiled and its searcher made once for the vector, so its
    /// automaton is kept from one value to the next. Of a dictionary's
    /// codes, each entry a row reads is matched once (RULES.md D1291). None
    /// of any other operands, so each row is then called.
    fn eval_batch(&self, args: &[Arg<'_>], rows: usize) -> Option<Result<Column>> {
        let [Arg::Column(Column::Texts(values)), Arg::Const(pattern), Arg::Const(flag)] = args else { return None };
        Some(self.of_texts(values, (pattern, flag), rows))
    }
}

impl LikeRegex {
    /// `eval_batch`'s work. Of each of the first `rows` of `values`, it is
    /// whether the row matches `pattern` under `flag`. It is Unknown of a
    /// null, and of every row if the pattern or the flag is null \[GR1\].
    fn of_texts(&self, values: &Texts, (pattern, flag): (&Value, &Value), rows: usize) -> Result<Column> {
        let (Some(pattern), Some(flag)) = (short(pattern)?, short(flag)?) else { return Ok(Column::Nulls(Nulls::new(rows))) };
        let regex = self.cache.compiled(&pattern, &flag)?;
        let mut searcher = regex.searcher();
        if let Some((coded, read)) = entries::read(values, rows) {
            let mut matched = Vec::with_capacity(read.len());
            for (e, wanted) in read.iter().enumerate() {
                let entry = coded.entries.get(e).filter(|_| *wanted);
                matched.push(entry.map(|entry| searcher.is_match(entry)).transpose()?);
            }
            let found: Vec<bool> = matched.iter().map(|m| *m == Some(true)).collect();
            let given: Vec<bool> = matched.iter().map(Option::is_some).collect();
            let of_row = |n: usize| coded.codes.get(n).is_some_and(|&code| found.get(index(code)) == Some(&true));
            let bits = Mask::from_bools(&(0..rows).map(|n| !values.is_null(n) && of_row(n)).collect::<Vec<_>>());
            return Ok(Column::Bools(Bools::new(bits, entries::nulls(values, coded, &given))));
        }
        let (mut bits, mut nulls) = (Mask::none(rows), Mask::none(rows));
        for n in 0..rows {
            match values.get(n) {
                Some(value) => {
                    if searcher.is_match(value)? {
                        bits.set(n);
                    }
                }
                None => nulls.set(n),
            }
        }
        Ok(Column::Bools(Bools::new(bits, nulls.any().then_some(nulls))))
    }
}

// Unit tests of the call over a vector against the call of each row
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
