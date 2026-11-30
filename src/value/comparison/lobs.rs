//! Large objects read for comparison [ISO/IEC 9075-2:2023 §8.2 GR3,
//! GR4]. A large object held out of row is compared only once read, so
//! each pair of them at one place in two values, in arrays, multisets,
//! rows and structured values alike, becomes a pair of truth values that
//! `compare` compares as the objects do.

use std::cmp::Ordering;
use std::sync::Arc;

use super::compare;
use crate::error::{Code, Result, SqlError};
use crate::value::lob::Lob;
use crate::value::types::lob::as_lob;
use crate::value::types::{MAX_TYPE_NESTING, Structured};
use crate::value::{Decimal, Value};

/// [ISO/IEC 9075-2:2023 §8.2] `compare`, of values that may be or hold
/// large objects, each read as it must be (`proxies`).
///
/// # Errors
///
/// As reading a large object fails; SQLCODE -910 if a value nests deeper
/// than a type may.
pub fn compare_checked(a: &Value, b: &Value) -> Result<Option<Ordering>> {
    Ok(match proxies(a, b)? {
        Some((x, y)) => compare(&x, &y),
        None => compare(a, b),
    })
}

/// [ISO/IEC 9075-2:2023 §8.2 GR3, GR4] `a` and `b`, each large object of
/// one and the string of its family at the same place in the other made
/// truth values. They are compared a chunk at a time, in arrays, multisets,
/// rows and structured values alike, and become TRUE and whether they are
/// equal. So `compare` and the rules of composite values give "=" and
/// "<>" of the values, the operations a large object takes [§9.14 SR3].
/// None if neither holds a large object, as most do not, and then the
/// values themselves serve.
///
/// # Errors
///
/// As `compare_checked`.
pub fn proxies(a: &Value, b: &Value) -> Result<Option<(Value, Value)>> {
    if !holds_lob(a, 0)? && !holds_lob(b, 0)? {
        return Ok(None);
    }
    proxied(a, b, 0, Some(&binary_equal)).map(Some)
}

/// \[DESIGN\] Two large objects of one kind equal as `Lob::compare_to`
/// says, under the default collation or as binary.
fn binary_equal(a: &Lob, b: &Lob) -> Result<bool> {
    Ok(a.compare_to(b)?.is_eq())
}

/// How two large objects are told equal, under a collation or not.
pub type LobEquality<'e> = &'e dyn Fn(&Lob, &Lob) -> Result<bool>;

/// `proxies` of `a` and `b`, two large objects at one place told equal by
/// `equal`. With no `equal` they are not read, and each proxy is TRUE
/// whether they are equal or not.
///
/// # Errors
///
/// As `compare_checked`.
pub fn lob_proxies(a: &Value, b: &Value, equal: Option<LobEquality<'_>>) -> Result<(Value, Value)> {
    proxied(a, b, 0, equal)
}

/// `proxies` of each pair of `xs` and `ys`, the fields of two rows. None
/// if no field holds a large object.
///
/// # Errors
///
/// As `compare_checked`.
pub fn row_proxies(xs: &[Value], ys: &[Value]) -> Result<Option<(Vec<Value>, Vec<Value>)>> {
    if !any_lob(xs)? && !any_lob(ys)? {
        return Ok(None);
    }
    let (mut ps, mut qs) = (Vec::with_capacity(xs.len()), Vec::with_capacity(ys.len()));
    for (x, y) in xs.iter().zip(ys) {
        let (p, q) = proxied(x, y, 0, Some(&binary_equal))?;
        ps.push(p);
        qs.push(q);
    }
    // Fields past the shorter, of rows not of one degree, which no rule
    // pairs.
    ps.extend(xs.iter().skip(ys.len()).cloned());
    qs.extend(ys.iter().skip(xs.len()).cloned());
    Ok(Some((ps, qs)))
}

/// Whether any of `values` is or holds a large object.
///
/// # Errors
///
/// SQLCODE -910 if a value nests deeper than a type may.
pub fn any_lob(values: &[Value]) -> Result<bool> {
    for v in values {
        if holds_lob(v, 0)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `v` is or holds a large object, `depth` levels into arrays,
/// multisets, rows and structured values.
fn holds_lob(v: &Value, depth: usize) -> Result<bool> {
    if depth > MAX_TYPE_NESTING {
        return Err(too_deep());
    }
    match v {
        Value::Lob(_) => Ok(true),
        Value::Array(parts) | Value::Multiset(parts) | Value::Row(parts) => any_held(parts, depth),
        Value::Structured(s) => any_held(&s.attributes, depth),
        Value::Null
        | Value::Char(_)
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Binary(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Reference(_)
        | Value::Json(_)
        | Value::Extension(_)
        | Value::Xml(_) => Ok(false),
    }
}

/// Whether any of `parts`, `depth` levels in, holds a large object.
fn any_held(parts: &[Value], depth: usize) -> Result<bool> {
    for p in parts {
        if holds_lob(p, depth.saturating_add(1))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `proxies`, `depth` levels into arrays, multisets, rows and structured
/// values, the kinds `holds_lob` looks into, two large objects told equal
/// by `equal`, or not read if none.
fn proxied(a: &Value, b: &Value, depth: usize, equal: Option<LobEquality<'_>>) -> Result<(Value, Value)> {
    if depth > MAX_TYPE_NESTING {
        return Err(too_deep());
    }
    if let Some(pair) = composite_proxies(a, b, depth.saturating_add(1), equal)? {
        return Ok(pair);
    }
    // A large object and the null value make TRUE for the large object,
    // so the proxies are as null as the values.
    if let (Value::Lob(_), Value::Null) = (a, b) {
        return Ok((Value::Bool(true), Value::Null));
    }
    if let (Value::Null, Value::Lob(_)) = (a, b) {
        return Ok((Value::Null, Value::Bool(true)));
    }
    if let (Value::Lob(l), other) | (other, Value::Lob(l)) = (a, b)
        && let Some(them) = as_lob(other, l.kind())
    {
        let same = match equal {
            Some(equal) => equal(l, &them)?,
            None => true,
        };
        return Ok((Value::Bool(true), Value::Bool(same)));
    }
    Ok((a.clone(), b.clone()))
}

/// The proxies of two arrays, multisets, rows or structured values whose
/// parts, `depth` levels in, pair. None if `a` and `b` are not two of one
/// such kind, or their parts do not pair, and then `compare` decides
/// without reading their parts.
fn composite_proxies(a: &Value, b: &Value, depth: usize, equal: Option<LobEquality<'_>>) -> Result<Option<(Value, Value)>> {
    if let (Value::Array(x), Value::Array(y)) = (a, b) {
        return Ok(paired(x, y, depth, equal)?.map(|(xs, ys)| (Value::Array(xs.into()), Value::Array(ys.into()))));
    }
    if let (Value::Row(x), Value::Row(y)) = (a, b) {
        return Ok(paired(x, y, depth, equal)?.map(|(xs, ys)| (Value::Row(xs.into()), Value::Row(ys.into()))));
    }
    if let (Value::Multiset(x), Value::Multiset(y)) = (a, b) {
        return multiset_proxies(x, y, depth, equal);
    }
    if let (Value::Structured(x), Value::Structured(y)) = (a, b) {
        return structured_proxies(x, y, depth, equal);
    }
    Ok(None)
}

/// The proxies of `x` and `y`, part by part, if they have as many parts.
fn paired(x: &[Value], y: &[Value], depth: usize, equal: Option<LobEquality<'_>>) -> Result<Option<(Vec<Value>, Vec<Value>)>> {
    if x.len() != y.len() {
        return Ok(None);
    }
    let (mut xs, mut ys) = (Vec::with_capacity(x.len()), Vec::with_capacity(y.len()));
    for (p, q) in x.iter().zip(y) {
        let (p, q) = proxied(p, q, depth, equal)?;
        xs.push(p);
        ys.push(q);
    }
    Ok(Some((xs, ys)))
}

/// [ISO/IEC 9075-2:2023 §9.10 GR2e] Two structured values compare by their
/// keys if both have one, so only the keys are read. Else they compare by
/// their most specific types, then their attributes, so the attributes of
/// two of one type are read.
fn structured_proxies(x: &Structured, y: &Structured, depth: usize, equal: Option<LobEquality<'_>>) -> Result<Option<(Value, Value)>> {
    let with = |s: &Structured, attributes: Arc<[Value]>, key: Option<Value>| {
        Value::Structured(Arc::new(Structured { of: Arc::clone(&s.of), attributes, key }))
    };
    if let (Some(k), Some(l)) = (&x.key, &y.key) {
        let (p, q) = proxied(k, l, depth, equal)?;
        return Ok(Some((with(x, Arc::clone(&x.attributes), Some(p)), with(y, Arc::clone(&y.attributes), Some(q)))));
    }
    if x.of != y.of {
        return Ok(None);
    }
    Ok(paired(&x.attributes, &y.attributes, depth, equal)?
        .map(|(xs, ys)| (with(x, xs.into(), x.key.clone()), with(y, ys.into(), y.key.clone()))))
}

/// [ISO/IEC 9075-2:2023 §8.2 GR1b iii] Two multisets of one cardinality
/// pair their elements in no order, so each element may meet any of the
/// other. Each element but a null one becomes the number of its class,
/// the place of the first element of either equal to it, and the
/// multisets compare as these numbers do. That reads each pair of
/// elements at most once. None if their cardinalities differ, which
/// decides, or if neither holds a large object. None too if some pair of
/// elements is of unknown equality, as rows with a null field are, as no
/// class holds such an element, and then the multisets compare unread.
fn multiset_proxies(x: &[Value], y: &[Value], depth: usize, equal: Option<LobEquality<'_>>) -> Result<Option<(Value, Value)>> {
    let held = x.iter().chain(y).try_fold(false, |held, p| Ok::<bool, SqlError>(held || holds_lob(p, depth)?))?;
    if x.len() != y.len() || !held {
        return Ok(None);
    }
    let all: Vec<&Value> = x.iter().chain(y).collect();
    let mut classes = Vec::with_capacity(all.len());
    for at in 0..all.len() {
        let Some(class) = class_of(&all, at, depth, equal)? else { return Ok(None) };
        classes.push(class);
    }
    let ys = classes.split_off(x.len());
    Ok(Some((Value::Multiset(classes.into()), Value::Multiset(ys.into()))))
}

/// The class of the element of `all` at `at`, the null value for a null
/// one, else the number of the first element equal to it. As equality is
/// transitive, that first element is the first of its class. None if its
/// equality with an earlier one is unknown.
fn class_of(all: &[&Value], at: usize, depth: usize, equal: Option<LobEquality<'_>>) -> Result<Option<Value>> {
    let Some(&v) = all.get(at) else { return Ok(None) };
    if matches!(v, Value::Null) {
        return Ok(Some(Value::Null));
    }
    for (place, &w) in all.iter().enumerate().take(at) {
        if matches!(w, Value::Null) {
            continue;
        }
        let (p, q) = proxied(v, w, depth, equal)?;
        match compare(&p, &q) {
            Some(Ordering::Equal) => return Ok(Some(class_number(place))),
            Some(Ordering::Less | Ordering::Greater) => {}
            None => return Ok(None),
        }
    }
    Ok(Some(class_number(at)))
}

/// The number of the class first of which is the element at `place`. A
/// `usize` fits an `i128` on every target, so the fallback is never taken.
fn class_number(place: usize) -> Value {
    Value::Exact(Decimal::new(i128::try_from(place).unwrap_or(i128::MAX), 0))
}

/// A value nested deeper than any type nests.
fn too_deep() -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] a value nested deeper than the {MAX_TYPE_NESTING} levels a type may"))
}
