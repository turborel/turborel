//! Unit tests of comparisons across kinds of value (`comparison.rs`):
//! a large object or a plug-in's value on the right, a truth value with
//! another kind, an infinite double, and values nested past a type's
//! depth.

use std::sync::Arc;

use super::*;
use crate::error::Code;
use crate::value::lob::{Lob, LobKind, Part};
use crate::value::types::MAX_TYPE_NESTING;
use crate::value::types::{Structured, UdtName};

fn text(s: &str) -> Value {
    Value::Char(s.into())
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.2] [DESIGN] (RULES.md D68) a
/// comparison reads the same in either order. A string and a character
/// large object held inline compare as its kind says, reversed when the
/// object is on the right. An FT_Pattern value on the right compares by
/// its kind, reversed. A truth value with a number, or a number with a
/// truth value, is not comparable [§4.6.2].
#[test]
fn either_order_compares_alike() {
    let lob = Value::Lob(Lob::of_text("b"));
    assert_eq!(compare(&lob, &text("a")), Some(Ordering::Greater));
    assert_eq!(compare(&text("a"), &lob), Some(Ordering::Less));
    let (x, y) = (crate::fulltext::types::ft_pattern("x").unwrap(), crate::fulltext::types::ft_pattern("y").unwrap());
    assert_eq!(compare(&x, &y), Some(Ordering::Less));
    assert_eq!(compare(&y, &x), Some(Ordering::Greater));
    assert_eq!(compare(&text("x"), &x), None);
    let one = Value::Exact(Decimal::new(1, 0));
    assert_eq!(compare(&Value::Bool(true), &one), None);
    assert_eq!(compare(&one, &Value::Bool(true)), None);
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.2 GR2] a DECFLOAT compares with an
/// infinite double as every finite number does, so it is less than
/// positive infinity and greater than negative infinity.
#[test]
fn a_decfloat_is_between_the_infinities() {
    let d = Value::DecFloat(DecFloat::new(5, 0, 34).unwrap());
    assert_eq!(compare(&d, &Value::Approx(f64::INFINITY)), Some(Ordering::Less));
    assert_eq!(compare(&d, &Value::Approx(f64::NEG_INFINITY)), Some(Ordering::Greater));
}

/// Verifies: [DESIGN] (RULES.md R-CF-6) a value nested deeper than a type
/// may (16 levels) is refused with SQLCODE -910 as it is searched for a
/// large object, alone or as a part. One as deep as a type may is
/// searched, and a large object is found in it.
#[test]
fn values_nested_past_a_types_depth_are_refused() {
    let nest = |depth: usize, inner: Value| (0..depth).fold(inner, |v, _| Value::Array(Arc::from(vec![v])));
    let deep = nest(MAX_TYPE_NESTING.saturating_add(2), text("a"));
    assert_eq!(any_lob(std::slice::from_ref(&deep)).unwrap_err().code, Code::Api);
    let row = Value::Row(Arc::from(vec![text("b"), deep.clone()]));
    assert_eq!(any_lob(&[row]).unwrap_err().code, Code::Api);
    assert_eq!(compare_checked(&deep, &deep).unwrap_err().code, Code::Api);
    assert!(any_lob(&[nest(MAX_TYPE_NESTING, Value::Lob(Lob::of_text("c")))]).unwrap());
}

/// A character large object of `text`, held as two parts, so not inline
/// and compared only once read.
fn unread(text: &str) -> Value {
    let (head, tail) = text.split_at(1);
    let part = |s: &str| Part::Inline(Arc::from(s.as_bytes()), u64::try_from(s.chars().count()).unwrap());
    Value::Lob(Lob::of_parts(LobKind::Character, vec![part(head), part(tail)]))
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.2 GR1b iii, GR3] [§9.10 GR2e] a large
/// object inside a multiset or a structured value is read for comparison,
/// as one inside an array or a row is. Two multisets of the same large
/// objects in another order are equal, and of another object unequal. Two
/// structured values of one type and equal large objects are equal. It is
/// a regression test, as both once compared unknown, their large objects
/// never read.
#[test]
fn large_objects_in_multisets_and_structured_values_are_read() {
    let bag = |vs: Vec<Value>| Value::Multiset(Arc::from(vs));
    let (ab, cd) = (unread("ab"), unread("cd"));
    let same = bag(vec![text("cd"), text("ab")]);
    assert_eq!(compare_checked(&bag(vec![ab.clone(), cd.clone()]), &same).unwrap(), Some(Ordering::Equal));
    assert_eq!(compare_checked(&bag(vec![ab.clone(), ab.clone()]), &same).unwrap(), Some(Ordering::Less));
    let of = Arc::new(UdtName::new("s", "t"));
    let udt = |v: Value| Value::Structured(Arc::new(Structured::new(Arc::clone(&of), Arc::from(vec![v]))));
    assert_eq!(compare_checked(&udt(cd.clone()), &udt(text("cd"))).unwrap(), Some(Ordering::Equal));
    assert!(matches!(compare_checked(&udt(cd), &udt(ab)).unwrap(), Some(Ordering::Less | Ordering::Greater)));
}
