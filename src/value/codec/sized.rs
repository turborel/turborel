//! \[DESIGN\] (RULES.md D30) The sizes of a row checked once before it is
//! encoded, so the value codec's encoders stay infallible. Every count and
//! length the codec writes is a `u32`. A row of more values, a composite
//! value of more parts, or a string, a JSON value's stored form or a
//! value of a plug-in's type of more octets is refused with SQLCODE -900
//! here, and none reaches an encoder, whose count would be cut.
//!
//! Most are bound tighter by other limits. An array and a multiset hold at
//! most 65,535 elements, a character string 32,767 characters and a JSON
//! value 256 MiB (CONFORMANCE.md, Limits). A row's degree and a plug-in's
//! value are bound by nothing else.

use crate::bytes::fits_within;
use crate::error::Result;
use crate::value::Value;

/// Checks that each count and length the value codec writes of `row`
/// (`put_row`) is one a stored `u32` holds.
///
/// # Errors
///
/// SQLCODE -900 if one is past `u32::MAX`.
pub(crate) fn sized(row: &[Value]) -> Result<()> {
    sized_within(row, usize::try_from(u32::MAX).unwrap_or(usize::MAX))
}

/// As `sized`, each count and length checked to be at most `limit`, which
/// a test may make small.
///
/// # Errors
///
/// SQLCODE -900 if one is past `limit`.
pub(super) fn sized_within(row: &[Value], limit: usize) -> Result<()> {
    fits_within(row.len(), limit, "a row's values")?;
    // The parts of composite values met, checked after the row. A row of
    // none allocates nothing.
    let mut nested: Vec<&[Value]> = Vec::new();
    let mut next = Some(row);
    while let Some(values) = next.take().or_else(|| nested.pop()) {
        for v in values {
            checked(v, limit, &mut nested)?;
        }
    }
    Ok(())
}

/// Checks the lengths of `v` itself against `limit`, and adds its parts,
/// if it is composite, to `nested`.
///
/// # Errors
///
/// SQLCODE -900 if one is past `limit`.
fn checked<'v>(v: &'v Value, limit: usize, nested: &mut Vec<&'v [Value]>) -> Result<()> {
    match v {
        Value::Char(s) => fits_within(s.len(), limit, "a character string's octets"),
        Value::Binary(b) | Value::Reference(b) => fits_within(b.bytes().len(), limit, "a binary string's octets"),
        Value::Lob(l) => l.inline().map_or(Ok(()), |bytes| fits_within(bytes.len(), limit, "a large object's octets held inline")),
        Value::Json(j) => fits_within(j.bytes().len(), limit, "a JSON value's stored form"),
        Value::Extension(e) => fits_within(e.bytes.len(), limit, "a value of a plug-in's type"),
        Value::Array(parts) | Value::Multiset(parts) | Value::Row(parts) => {
            fits_within(parts.len(), limit, "a composite value's parts")?;
            nested.push(parts);
            Ok(())
        }
        Value::Structured(s) => {
            fits_within(s.attributes.len(), limit, "a structured value's attributes")?;
            nested.push(&s.attributes);
            if let Some(key) = &s.key {
                nested.push(std::slice::from_ref(key));
            }
            Ok(())
        }
        // An XML value is written as its stored form, a binary large
        // object, which its own limits bound (RULES.md D106).
        Value::Null
        | Value::Exact(_)
        | Value::Approx(_)
        | Value::DecFloat(_)
        | Value::Bool(_)
        | Value::Datetime(_)
        | Value::Interval(_)
        | Value::Xml(_) => Ok(()),
    }
}

// Unit tests of the sizes checked, of a limit made small (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::error::Code;
    use crate::json::Keys;
    use crate::value::json::Json;
    use crate::value::types::{ExtensionValue, Structured, UNREGISTERED, UdtName};
    use crate::value::{Binary, Decimal};

    /// The code `row` is refused with, of a limit of 3, if any.
    fn refused(row: &[Value]) -> Option<Code> {
        sized_within(row, 3).err().map(|e| e.code)
    }

    /// Verifies: [DESIGN] RULES.md D30. Each count and length the value
    /// codec writes as a `u32` is checked against the limit before a
    /// record is encoded. A row's values, a string's octets, a JSON value's
    /// stored form, a plug-in's value's bytes, a composite value's parts
    /// and a structured value's attributes and key past it are SQLCODE
    /// -900, at any depth, and those at it pass. A regression test. These
    /// counts were cut to `u32::MAX` as they were written.
    #[test]
    fn sizes_past_the_limit_are_refused() {
        let n = |units| Value::Exact(Decimal::new(units, 0));
        let three: Arc<[Value]> = Arc::from(vec![n(1), n(2), n(3)]);
        let four: Arc<[Value]> = Arc::from(vec![n(1), n(2), n(3), n(4)]);
        assert_eq!(refused(&three), None);
        assert_eq!(refused(&four), Some(Code::Unsupported), "a row's values");
        let past = [
            Value::Char("abcd".into()),
            Value::Binary(Binary::of(b"abcd")),
            Value::Reference(Binary::of(b"abcd")),
            Value::Json(Json::parse("[1, 2, 3]", Keys::Any).unwrap()),
            Value::Extension(ExtensionValue { kind: &UNREGISTERED, bytes: Arc::from(&b"abcd"[..]) }),
            Value::Array(Arc::clone(&four)),
            Value::Multiset(Arc::clone(&four)),
            Value::Row(Arc::clone(&four)),
            Value::Array(Arc::from(vec![Value::Row(Arc::from(vec![Value::Char("abcd".into())]))])),
            structured(Arc::clone(&four), None),
            structured(Arc::clone(&three), Some(Value::Char("abcd".into()))),
        ];
        for v in past {
            assert_eq!(refused(std::slice::from_ref(&v)), Some(Code::Unsupported), "{v:?}");
        }
        let within = [Value::Char("abc".into()), Value::Array(Arc::clone(&three)), structured(three, Some(n(7))), Value::Null];
        assert_eq!(refused(&within), None);
        assert_eq!(sized(&four).map_err(|e| e.code), Ok(()), "of the limit of a u32");
    }

    /// A value of a structured type of `attributes` and `key`.
    fn structured(attributes: Arc<[Value]>, key: Option<Value>) -> Value {
        let of = Arc::new(UdtName { schema: "S".into(), name: "T".into() });
        Value::Structured(Arc::new(Structured { key, ..Structured::new(of, attributes) }))
    }
}
