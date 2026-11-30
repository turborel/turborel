//! \[DESIGN\] (RULES.md D360) How a text a scan judges compares with a
//! conjunct's constants: padded with spaces [X3.135-1986 §5.11 GR5], or,
//! under a collation of NO PAD that orders strings as their octets do,
//! by their octets (RULES.md D1183).

use std::cmp::Ordering;

use crate::index::Probe;
use crate::storage::bound::holds;
use crate::storage::{Condition, Conjunct};
use crate::value::{Value, compare_strings};

/// A constant a text is compared with, and how.
#[derive(Debug, Clone, Copy)]
pub(super) enum Against<'c> {
    /// Each padded with spaces to the other's length [X3.135-1986 §5.11
    /// GR5].
    Padded(&'c str),
    /// [ISO/IEC 9075-2:2023 §4.3.2] Their octets, a prefix the less, as a
    /// collation of NO PAD that orders strings as their octets do compares
    /// them (RULES.md D1183).
    Unpadded(&'c [u8]),
}

/// The order of `text` against `constant`, as it says they compare.
pub(super) fn text_order(text: &str, constant: Against<'_>) -> Ordering {
    match constant {
        Against::Padded(c) => compare_strings(text, c),
        Against::Unpadded(octets) => text.as_bytes().cmp(octets),
    }
}

/// \[DESIGN\] Whether `conjunct` is true of a text not null, each
/// constant's order against it as `order` gives it, as `matches_key`
/// judges it of the text's value (`value::compare` of two strings is
/// `compare_strings`). None if a constant is neither a string nor a null.
pub(super) fn text_keeps(conjunct: &Conjunct, order: &dyn Fn(Against<'_>) -> Option<Ordering>) -> Option<bool> {
    match conjunct {
        // Each operand of one column, never itself an OR (`judged_conjunct`).
        Conjunct::Any(each) => each.iter().try_fold(false, |any, c| Some(any | leaf_text_keeps(c, order)?)),
        Conjunct::Condition(_) | Conjunct::Null { .. } | Conjunct::In { .. } | Conjunct::NotIn { .. } | Conjunct::Unpadded { .. } => {
            leaf_text_keeps(conjunct, order)
        }
        Conjunct::Dynamic { .. } | Conjunct::Spans { .. } | Conjunct::Among { .. } | Conjunct::Paired { .. } | Conjunct::Like { .. } => {
            None
        }
    }
}

/// As `text_keeps`, of a conjunct not an OR.
fn leaf_text_keeps(conjunct: &Conjunct, order: &dyn Fn(Against<'_>) -> Option<Ordering>) -> Option<bool> {
    // A string gives its comparison, a null never holds, and another value is not known.
    let of = |v: &Value, truth: &dyn Fn(Option<Ordering>) -> bool| {
        if let Value::Char(c) = v { Some(truth(order(Against::Padded(c)))) } else { v.is_null().then_some(false) }
    };
    let equal = |v: &Value| of(v, &|o| o == Some(Ordering::Equal));
    let apart = |v: &Value| of(v, &|o| o.is_some_and(Ordering::is_ne));
    match conjunct {
        Conjunct::Null { not, .. } => Some(*not),
        Conjunct::Condition(Condition { probe: Probe::Compare { op, value: Value::Char(c) }, .. }) => {
            Some(holds(*op, order(Against::Padded(c))))
        }
        Conjunct::Unpadded { op, octets, .. } => Some(holds(*op, order(Against::Unpadded(octets)))),
        Conjunct::In { values, .. } => values.iter().try_fold(false, |any, v| Some(any | equal(v)?)),
        Conjunct::NotIn { values, .. } => values.iter().try_fold(true, |all, v| Some(all & apart(v)?)),
        Conjunct::Condition(_)
        | Conjunct::Any(_)
        | Conjunct::Dynamic { .. }
        | Conjunct::Spans { .. }
        | Conjunct::Among { .. }
        | Conjunct::Paired { .. }
        | Conjunct::Like { .. } => None,
    }
}
