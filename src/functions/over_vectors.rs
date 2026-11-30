//! \[DESIGN\] The bodies over vectors of built-in scalar functions
//! (RULES.md D363, `ScalarFunction::eval_batch`). UPPER and LOWER of
//! character strings fold a vector's text, its ASCII whole and any other
//! string by string [ISO/IEC 9075-2:2023 §6.33 GR7d], or a dictionary's
//! entries once. A length counts each string, or each entry once [ISO/IEC
//! 9075:1992 §6.6 GR4, GR5]. ABS of integers or approximate numbers negates
//! those below 0 [ISO/IEC 9075-2:2023 §6.31 GR8]. EXTRACT of a datetime's
//! field and CAST of a datetime to a datetime type compute a vector's
//! microseconds
//! (`datetimes.rs`, RULES.md D1320). Each gives what the function's call
//! gives of each row, and a null of a null.

pub(crate) mod datetimes;

use std::sync::Arc;

use super::strings::fold::folded_text;
use crate::storage::mask::index;
use crate::storage::{Coded, Floats, Ints, Mask, Texts};

/// Which lengths a vector's fold may give its strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lengths {
    /// Any, of the fold registered, which cuts nothing.
    Any,
    /// Each string's own, of a fold bound to a declared type, whose call
    /// cuts a longer one (RULES.md D1448).
    Kept,
}

/// [ISO/IEC 9075-2:2023 §6.33 GR7d] `texts` folded to upper case, or
/// lower, each string as `folded_text` folds it, or a dictionary's entries
/// once, or none if a string's length changed that `lengths` keeps.
pub(super) fn folded(texts: &Texts, upper: bool, lengths: Lengths) -> Option<Texts> {
    if let Some(coded) = &texts.coded {
        let made = folded_strings(&coded.entries, upper, lengths)?;
        return Some(Texts::coded(Coded { codes: coded.codes.clone(), entries: Arc::new(made) }, texts.nulls.clone()));
    }
    folded_strings(texts, upper, lengths)
}

/// The strings of `texts`, none coded, folded in their places, of ASCII
/// alone a byte each, so every string keeps its place; else one by one,
/// none if `lengths` keeps them and one's octets or characters changed.
fn folded_strings(texts: &Texts, upper: bool, lengths: Lengths) -> Option<Texts> {
    if texts.text.is_ascii() {
        let text = if upper { texts.text.to_ascii_uppercase() } else { texts.text.to_ascii_lowercase() };
        return Some(Texts::new(text, texts.ends.clone(), texts.nulls.clone()));
    }
    let (mut text, mut ends, mut start) = (String::with_capacity(texts.text.len()), Vec::with_capacity(texts.ends.len()), 0);
    for &end in &texts.ends {
        let source = texts.text.get(start..end)?;
        let made = folded_text(source, upper).ok()?;
        if lengths == Lengths::Kept && (made.len() != source.len() || made.chars().count() != source.chars().count()) {
            return None;
        }
        text.push_str(&made);
        ends.push(text.len());
        start = end;
    }
    Some(Texts::new(text, ends, texts.nulls.clone()))
}

/// The count `count` gives of each of `texts`, an exact number of scale
/// 0, and a null of a null. Of a dictionary's strings, each entry is
/// counted once.
pub(super) fn counted(texts: &Texts, count: impl Fn(&str) -> usize) -> Ints {
    let rows = texts.len();
    let mut units: Vec<i64> = if let Some(coded) = &texts.coded {
        let entries: Vec<i64> = (0..coded.entries.len()).map(|e| whole(coded.entries.get(e).map_or(0, &count))).collect();
        coded.codes.iter().map(|&c| entries.get(index(c)).copied().unwrap_or(0)).collect()
    } else {
        (0..rows).map(|n| whole(texts.get(n).map_or(0, &count))).collect()
    };
    if let Some(nulls) = &texts.nulls {
        for (n, unit) in units.iter_mut().enumerate() {
            if nulls.get(n) {
                *unit = 0;
            }
        }
    }
    Ints::new(units, 0, texts.nulls.clone())
}

/// `n` as a count's units.
fn whole(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// [ISO/IEC 9075-2:2023 §6.31 GR8] The absolute value of each of `ints`,
/// of their scale. None if one's negation does not fit, and the call then
/// makes it past 64 bits.
pub(super) fn absolute_ints(ints: &Ints) -> Option<Ints> {
    let units = ints.units.iter().map(|&u| if u < 0 { u.checked_neg() } else { Some(u) }).collect::<Option<Vec<i64>>>()?;
    Some(Ints::new(units, ints.scale, ints.nulls.clone()))
}

/// [ISO/IEC 9075-2:2023 §6.31 GR8] The absolute value of each of
/// `floats`. A number below 0 is negated, and any other, -0 too, is kept
/// as it is. None if one not null is NaN, which no number compares with,
/// so the call raises an error of it.
pub(super) fn absolute_floats(floats: &Floats) -> Option<Floats> {
    let nulls = floats.nulls.as_ref();
    let nan = floats.numbers.iter().enumerate().any(|(n, x)| x.is_nan() && !nulls.is_some_and(|m: &Mask| m.get(n)));
    if nan {
        return None;
    }
    let numbers = floats.numbers.iter().map(|&x| if x < 0.0_f64 { -x } else { x }).collect();
    Some(Floats::new(numbers, floats.nulls.clone()))
}
