//! \[DESIGN\] What an array and a row share. Both are values made of
//! values, each of its own type, and their parts are written one after
//! another (RULES.md D68).
//!
//! ```text
//! value:  parts u32, then each part as `value::codec` writes it
//! record: parts u32, then per part 0 for null, or 1 then its record's
//!         length u32 and bytes, as the part's type writes them
//! ```

use std::cmp::Ordering;
use std::sync::Arc;

use crate::bytes::{Put, Reader};
use crate::error::{Code, Result, SqlError};
use crate::value::{Bucket, CompOp, DataType, NormKey, Value, codec, compare};

/// The flag of a part that is null, and of one present.
const ABSENT: u8 = 0;
const PRESENT: u8 = 1;

/// A value not of a column of `t`'s type.
pub(crate) fn mismatch(v: &Value, t: &DataType) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] {v} is not a value of a column of type {t}"))
}

/// [ISO/IEC 9075-2:2023 §8.2 GR1b] How two arrays' or rows' parts compare,
/// pair by pair. They compare as the first pair known unequal does, else
/// unknown if a pair is, else equal. Arrays of other cardinalities are
/// unequal \[GR1b ii\], the longer greater.
pub(crate) fn compare_parts(a: &[Value], b: &[Value]) -> Option<Ordering> {
    if a.len() != b.len() {
        return Some(a.len().cmp(&b.len()));
    }
    let mut known = true;
    for (x, y) in a.iter().zip(b) {
        match compare(x, y) {
            Some(Ordering::Equal) => {}
            Some(unequal) => return Some(unequal),
            None => known = false,
        }
    }
    known.then_some(Ordering::Equal)
}

/// [ISO/IEC 9075-2:2023 §4.2.4] Whether `t` is S-ordered, S the types
/// `member` holds of. It is if it is one of them, a row with a field of a
/// type so, a collection whose element type is, or a distinct type whose
/// source is.
fn ordered_by(t: &DataType, member: fn(&DataType) -> bool) -> bool {
    member(t)
        || match t {
            DataType::Array(a) => ordered_by(&a.element, member),
            DataType::Multiset(m) => ordered_by(&m.element, member),
            DataType::Row(r) => r.fields.iter().any(|f| ordered_by(&f.data_type, member)),
            // Ordered by MAP of its cast to its source [§11.51 GR2c].
            DataType::Distinct(d) => ordered_by(&d.source, member),
            DataType::Character { .. }
            | DataType::Varying { .. }
            | DataType::Exact { .. }
            | DataType::Approximate { .. }
            | DataType::DecFloat { .. }
            | DataType::Binary { .. }
            | DataType::VarBinary { .. }
            | DataType::Lob { .. }
            | DataType::Boolean
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Json
            | DataType::Extension(_)
            | DataType::Xml(_) => false,
        }
}

/// [ISO/IEC 9075-2:2023 §4.2.4] Whether `t` is array-ordered.
pub(crate) fn array_ordered(t: &DataType) -> bool {
    ordered_by(t, |t| matches!(t, DataType::Array(_)))
}

/// [ISO/IEC 9075-2:2023 §4.2.4] Whether `t` is LOB-ordered.
pub(crate) fn lob_ordered(t: &DataType) -> bool {
    ordered_by(t, DataType::is_lob)
}

/// \[DESIGN\] Whether a value of `t` may hold a large object or an XML
/// value, which a table may keep apart (RULES.md D79, D106). It may if
/// `t` is LOB-ordered or XML-ordered, or holds a structured type, whose
/// attributes may.
pub(crate) fn may_keep_apart(t: &DataType) -> bool {
    ordered_by(t, |t| t.is_lob() || matches!(t, DataType::Xml(_) | DataType::Structured(_)))
}

/// [ISO/IEC 9075-2:2023 §4.2.4] Whether `t` is multiset-ordered. The S of
/// its definition is the multiset types and the distinct types whose
/// source is one, and `ordered_by` finds a distinct type's source.
pub(crate) fn multiset_ordered(t: &DataType) -> bool {
    ordered_by(t, |t| matches!(t, DataType::Multiset(_)))
}

/// [ISO/IEC 9075-14:2006 draft §4.1.2] Whether `t` is XML-ordered. It is
/// an XML type, or one an XML type is part of, as `ordered_by` finds it.
pub(crate) fn xml_ordered(t: &DataType) -> bool {
    ordered_by(t, |t| matches!(t, DataType::Xml(_)))
}

/// [ISO/IEC 9075-2:2023 §9.12 SR3, §9.13 SR3, §9.14 SR3] What in `t` no
/// ordering or grouping operation takes, named in the plural. It is XML
/// values, of an XML-ordered type [ISO/IEC 9075-14:2006 draft §10.9 to
/// §10.11], large objects, of a LOB-ordered type, arrays, of an
/// array-ordered one, or multisets, of a multiset-ordered one. Another
/// type has none.
pub(crate) fn unordered(t: &DataType) -> Option<&'static str> {
    if xml_ordered(t) {
        Some("XML values")
    } else if lob_ordered(t) {
        Some("large objects")
    } else if array_ordered(t) {
        Some("arrays")
    } else if multiset_ordered(t) {
        Some("multisets")
    } else {
        None
    }
}

/// \[EXTENSION\] Whether `t` is S-ordered, S the types of the kinds
/// beyond the standard whose values have no order (`SqlType::ordered`),
/// such as VECTOR's (RULES.md D93).
pub(crate) fn orderless(t: &DataType) -> bool {
    ordered_by(t, orderless_kind)
}

/// Whether `t` is of a kind beyond the standard whose values have no order.
fn orderless_kind(t: &DataType) -> bool {
    if let DataType::Extension(e) = t { !e.kind.ordered() } else { false }
}

/// [ISO/IEC 9075-2:2023 §4.2.4] Whether `t` is S-ordered of the set of
/// structured types.
pub(crate) fn structured_ordered(t: &DataType) -> bool {
    ordered_by(t, |t| matches!(t, DataType::Structured(_)))
}

/// [ISO/IEC 9075-2:2023 §4.2.4] Whether `t` is row-ordered.
pub(crate) fn row_ordered(t: &DataType) -> bool {
    ordered_by(t, |t| matches!(t, DataType::Row(_)))
}

/// How deep collections and rows nest in `t`, 0 of a predefined type.
pub(crate) fn nesting(t: &DataType) -> usize {
    match t {
        DataType::Array(a) => nesting(&a.element).saturating_add(1),
        DataType::Multiset(m) => nesting(&m.element).saturating_add(1),
        DataType::Row(r) => r.fields.iter().map(|f| nesting(&f.data_type)).max().unwrap_or(0).saturating_add(1),
        DataType::Distinct(d) => nesting(&d.source),
        DataType::Character { .. }
        | DataType::Varying { .. }
        | DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Date
        | DataType::Time { .. }
        | DataType::Timestamp { .. }
        | DataType::Interval(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => 0,
    }
}

/// Kleene's AND of truth values, `None` being unknown.
fn and(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        (None | Some(true), None) | (None, Some(true)) => None,
    }
}

/// Kleene's OR of truth values, `None` being unknown.
fn or(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    and(a.map(|x| !x), b.map(|x| !x)).map(|x| !x)
}

/// [ISO/IEC 9075-2:2023 §8.2 GR1b i, GR7] "x = y" of two values, rows
/// field by field, so of nested rows too. `None` is unknown.
fn equal(x: &Value, y: &Value) -> Option<bool> {
    if let (Value::Row(a), Value::Row(b)) = (x, y) {
        return rows_equal(a, b);
    }
    compare(x, y).map(Ordering::is_eq)
}

/// [ISO/IEC 9075-2:2023 §8.2 GR7] "x < y" of two values. Of rows it is
/// true if the fields are equal up to one less, so of nested rows too.
fn less(x: &Value, y: &Value) -> Option<bool> {
    if let (Value::Row(a), Value::Row(b)) = (x, y) {
        return rows_less(a, b);
    }
    compare(x, y).map(Ordering::is_lt)
}

/// [ISO/IEC 9075-2:2023 §8.2 GR1b i] Whether rows `xs` and `ys` are
/// equal. It is the AND of their fields' equality, so a pair known unequal
/// makes it False though another is Unknown.
fn rows_equal(xs: &[Value], ys: &[Value]) -> Option<bool> {
    if xs.len() != ys.len() {
        return Some(false);
    }
    let mut all = Some(true);
    for (x, y) in xs.iter().zip(ys) {
        all = and(all, equal(x, y));
    }
    all
}

/// [ISO/IEC 9075-2:2023 §8.2 GR7] Whether row `xs` is less than row `ys`.
fn rows_less(xs: &[Value], ys: &[Value]) -> Option<bool> {
    let (mut any, mut before) = (Some(false), Some(true));
    for (x, y) in xs.iter().zip(ys) {
        any = or(any, and(before, less(x, y)));
        before = and(before, equal(x, y));
    }
    any
}

/// [ISO/IEC 9075-2:2023 §8.2 GR7] "Rx op Ry", rows of values of one
/// degree, each field a row compared so in turn. = and <> go as each pair
/// is equal. < and > go as the pairs are equal up to one less or greater.
/// <= and >= are the negation of > and <. `None` is unknown.
pub(crate) fn rows_hold(xs: &[Value], op: CompOp, ys: &[Value]) -> Option<bool> {
    let not = |t: Option<bool>| t.map(|b| !b);
    match op {
        CompOp::Eq => rows_equal(xs, ys),
        CompOp::Ne => not(rows_equal(xs, ys)),
        CompOp::Lt => rows_less(xs, ys),
        CompOp::Gt => rows_less(ys, xs),
        CompOp::Le => not(rows_less(ys, xs)),
        CompOp::Ge => not(rows_less(xs, ys)),
    }
}

/// The bucket of parts, shared by every value whose parts compare equal
/// with them. None if a part is null, as such a value equals nothing.
pub(crate) fn bucket_parts(parts: &[Value]) -> Option<Bucket> {
    parts.iter().map(crate::value::bucket).collect::<Option<Vec<_>>>().map(|b| Bucket::Composite(b.into()))
}

/// The form `Value::norm` gives parts, each part's.
pub(crate) fn norm_parts(parts: &[Value]) -> NormKey {
    NormKey::Composite(parts.iter().map(Value::norm).collect())
}

/// `parts` written as `<literal>`s, comma separated.
pub(crate) fn literals(parts: &[Value]) -> String {
    parts.iter().map(Value::to_literal).collect::<Vec<_>>().join(", ")
}

/// Appends `parts` to `out`, their count then each.
pub(crate) fn put_parts(parts: &[Value], out: &mut Vec<u8>) {
    // Checked by `codec::sized` before its record is encoded, and an array
    // and a multiset hold at most 65,535 elements, so the count is not cut.
    out.put_u32(crate::bytes::count_of(parts.len()));
    for p in parts {
        codec::put_value(out, p);
    }
}

/// Reads parts `put_parts` wrote, nested within what `r` reads.
///
/// # Errors
///
/// SQLCODE -916 if they are not parts, or nested too deep.
pub(crate) fn read_parts(r: &mut Reader<'_>) -> Result<Arc<[Value]>> {
    r.nested(|r| {
        let count = r.u32()?;
        // The parts are pushed one by one, so a corrupt count fails at the
        // first part missing.
        let mut parts = Vec::new();
        for _ in 0..count {
            parts.push(codec::value(r)?);
        }
        Ok(parts.into())
    })
}

/// The record bytes of `parts`, the part at each position of the type
/// `types` gives it.
///
/// # Errors
///
/// SQLCODE -910 if a part is not a value of its type; -900 if a part's
/// record is longer than its length holds.
pub(crate) fn encode_parts<'t>(parts: &[Value], mut types: impl FnMut(usize) -> Option<&'t DataType>, t: &DataType) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.put_u32(u32::try_from(parts.len()).map_err(|_| mismatch(&Value::Null, t))?);
    for (i, p) in parts.iter().enumerate() {
        if p.is_null() {
            out.put_u8(ABSENT);
            continue;
        }
        let part_type = types(i).ok_or_else(|| mismatch(p, t))?;
        out.put_u8(PRESENT);
        out.put_counted(&part_type.encode_record(p)?)?;
    }
    Ok(out)
}

/// The parts whose record bytes are `field`, each of the type `types`
/// gives its position. None if they are not such parts.
pub(crate) fn decode_parts<'t>(field: &[u8], mut types: impl FnMut(usize) -> Option<&'t DataType>) -> Option<Arc<[Value]>> {
    let mut r = Reader::new(field, "record");
    let count = usize::try_from(r.u32().ok()?).ok()?;
    let mut parts = Vec::new();
    for i in 0..count {
        let part = match r.u8().ok()? {
            ABSENT => Value::Null,
            PRESENT => types(i)?.decode_record(r.bytes().ok()?)?,
            _ => return None,
        };
        parts.push(part);
    }
    r.finish().ok()?;
    Some(parts.into())
}
