//! [X3.135-1986 §5.5] FLOAT(precision), REAL and DOUBLE PRECISION. They are
//! IEEE binary floating point, single for a precision up to REAL's, else
//! double.
//!
//! Its record bytes are its IEEE-754 bits, little-endian. Its key is the
//! bits, all inverted if negative, else with the sign bit set, big-endian.
//! So the bytes order as the numbers do, and -0.0 is keyed as 0.0, which
//! SQL compares equal.

use std::cmp::Ordering;

use super::{Descriptor, NUMBER_BYTES, SIGN, SqlType, take};
use crate::bytes::{Put, Reader};
use crate::error::{Code, Result, SqlError, SqlState, fail_with};
use crate::value::cast::{at_precision, numeric_literal, uncastable};
use crate::value::comparison::{compare_numbers, number_bucket};
use crate::value::{Bucket, DOUBLE_PRECISION, DataType, REAL_PRECISION, Value, assignment_rule, unassignable};
use crate::value::{Spelled, spelling};

/// The kind of FLOAT(precision).
#[derive(Debug)]
pub struct Approximate;

/// The one value of it.
pub static APPROXIMATE: Approximate = Approximate;

/// [ISO/IEC 9075:1992 §21.3.5 Description 3] The radix of its precision,
/// binary digits.
const BINARY_RADIX: u32 = 2;

/// The precision of `t`, an approximate numeric type.
fn precision_of(t: &DataType) -> u32 {
    if let DataType::Approximate { precision, .. } = t { *precision } else { DOUBLE_PRECISION }
}

/// `x`, the nearest `f64` of `v`, approximated in `t`.
///
/// # Errors
///
/// SQLSTATE 22003, as the rule `rule` says, if it is past the range of
/// `t`.
fn approximated(v: &Value, x: f64, t: &DataType, rule: &str) -> Result<Value> {
    let y = at_precision(x, precision_of(t));
    if y.is_finite() {
        return Ok(Value::Approx(y));
    }
    fail_with(Code::Data, SqlState::NUMERIC_VALUE_OUT_OF_RANGE, format!("[{rule}] {v} is outside the range of {t}"))
}

/// A value not of a column of `t`'s type.
fn mismatch(v: &Value, t: &DataType) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] {v} is not a value of a column of type {t}"))
}

impl SqlType for Approximate {
    fn name(&self) -> &'static str {
        "FLOAT"
    }

    /// As written, REAL, DOUBLE PRECISION, else FLOAT(p).
    fn written(&self, t: &DataType) -> String {
        match spelling(t) {
            Spelled::Real => "REAL".to_owned(),
            Spelled::DoublePrecision => "DOUBLE PRECISION".to_owned(),
            Spelled::Float | Spelled::Numeric | Spelled::Decimal | Spelled::Integer | Spelled::Smallint | Spelled::Bigint => {
                format!("FLOAT({})", precision_of(t))
            }
        }
    }

    /// [X3.135-1986 §4.2, ISO/IEC 9075-2:2023 §4.5.1] Any two numbers are
    /// comparable, exact, approximate or decimal floating-point.
    fn comparable(&self, other: &DataType) -> bool {
        other.is_numeric()
    }

    fn compare(&self, a: &Value, b: &Value) -> Option<Ordering> {
        compare_numbers(a, b)
    }

    fn bucket(&self, v: &Value) -> Option<Bucket> {
        number_bucket(v)
    }

    /// [ISO/IEC 9075:1992 §9.2 GR3k] A number approximated in the type. A
    /// REAL's is rounded to single precision [X3.135-1986 §8.7 GR7d]. One
    /// past its range has none [ISO/IEC 9075-2:2023 §9.2 GR3b xv 3].
    fn assign(&self, v: Value, t: &DataType, rule: &str) -> Result<Value> {
        match v.as_f64() {
            Some(x) => approximated(&v, x, t, &assignment_rule(rule, "ISO/IEC 9075-2:2023 §9.2 GR3b xv 3")),
            None => unassignable(&v, t, rule),
        }
    }

    /// [ISO/IEC 9075:1992 §6.10 GR4] A string's `<signed numeric literal>`,
    /// its spaces trimmed, cast \[GR4b\], and a number approximated \[GR4a\].
    fn cast(&self, v: Value, t: &DataType) -> Result<Value> {
        match v {
            Value::Null => Ok(Value::Null),
            Value::Char(s) => self.cast(numeric_literal(&s)?, t),
            Value::Exact(d) => Ok(Value::Approx(at_precision(d.to_f64(), precision_of(t)))),
            Value::Approx(x) => approximated(&v, x, t, "ISO/IEC 9075-2:2023 §6.13 GR9a ii"),
            Value::DecFloat(d) => approximated(&v, d.to_f64(), t, "ISO/IEC 9075-2:2023 §6.13 GR9a ii"),
            Value::Binary(_)
            | Value::Lob(_)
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
            | Value::Xml(_) => uncastable(&v, t),
        }
    }

    fn literal(&self, v: &Value) -> String {
        v.to_string()
    }

    fn text(&self, v: &Value) -> String {
        v.to_string()
    }

    fn position(&self, v: &Value) -> Option<f64> {
        if let Value::Approx(f) = v { Some(*f) } else { None }
    }

    /// [ISO/IEC 9075:1992 §21.3.5] Of the name it was written with, REAL,
    /// DOUBLE PRECISION or FLOAT, and the binary precision it holds values
    /// of.
    fn descriptor(&self, t: &DataType) -> Descriptor {
        let bits = if precision_of(t) <= REAL_PRECISION { REAL_PRECISION } else { DOUBLE_PRECISION };
        let name = match spelling(t) {
            Spelled::Real => "REAL",
            Spelled::DoublePrecision => "DOUBLE PRECISION",
            Spelled::Float | Spelled::Numeric | Spelled::Decimal | Spelled::Integer | Spelled::Smallint | Spelled::Bigint => "FLOAT",
        };
        Descriptor { precision: Some(bits), radix: Some(BINARY_RADIX), ..Descriptor::of(name) }
    }

    /// The bits, so every value, NaN and -0.0 included, reads back as it
    /// was.
    fn put_value(&self, v: &Value, out: &mut Vec<u8>) {
        out.put_u64(if let Value::Approx(f) = v { f.to_bits() } else { 0 });
    }

    fn value(&self, r: &mut Reader<'_>) -> Result<Value> {
        Ok(Value::Approx(f64::from_bits(r.u64()?)))
    }

    fn put_params(&self, t: &DataType, out: &mut Vec<u8>) {
        out.put_u32(precision_of(t));
    }

    fn params(&self, r: &mut Reader<'_>) -> Result<DataType> {
        Ok(DataType::Approximate { precision: r.u32()?, spelled: Spelled::Float })
    }

    fn record_width(&self, _: &DataType) -> Option<usize> {
        Some(NUMBER_BYTES)
    }

    fn encode_record(&self, v: &Value, t: &DataType) -> Result<Vec<u8>> {
        let Value::Approx(f) = v else { return Err(mismatch(v, t)) };
        Ok(f.to_bits().to_le_bytes().to_vec())
    }

    fn decode_record(&self, field: &[u8], _: &DataType) -> Option<Value> {
        Some(Value::Approx(f64::from_bits(u64::from_le_bytes(<[u8; NUMBER_BYTES]>::try_from(field).ok()?))))
    }

    fn encode_key(&self, v: &Value, t: &DataType, out: &mut Vec<u8>) -> Result<()> {
        let Value::Approx(f) = v else { return Err(mismatch(v, t)) };
        // SQL compares -0.0 and 0.0 as equal, so they share a key.
        let bits = if *f == 0.0_f64 { 0 } else { f.to_bits() };
        let ordered = if bits & SIGN == 0 { bits | SIGN } else { !bits };
        out.extend_from_slice(&ordered.to_be_bytes());
        Ok(())
    }

    fn decode_key(&self, rest: &mut &[u8], _: &DataType) -> Result<Value> {
        let word = <[u8; NUMBER_BYTES]>::try_from(take(rest, NUMBER_BYTES)?).map_err(|_| super::malformed())?;
        let ordered = u64::from_be_bytes(word);
        Ok(Value::Approx(f64::from_bits(if ordered & SIGN == 0 { !ordered } else { ordered ^ SIGN })))
    }

    /// Itself, since every approximate value is one of the column's. Of
    /// an exact or DECFLOAT number, the greatest `f64` not above it, which
    /// is its nearest or the one before that.
    fn anchor(&self, v: &Value, _: &DataType) -> Option<(Value, bool)> {
        let nearest = match v {
            Value::Approx(_) => return Some((v.clone(), true)),
            Value::Exact(d) => d.nearest(),
            Value::DecFloat(d) => d.to_f64(),
            Value::Null
            | Value::Char(_)
            | Value::Binary(_)
            | Value::Lob(_)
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
            | Value::Xml(_) => return None,
        };
        // Past the range of f64 the nearest is infinite, and the value is
        // below positive infinity, above negative.
        Some(match compare_numbers(v, &Value::Approx(nearest))? {
            Ordering::Equal => (Value::Approx(nearest), true),
            Ordering::Less => (Value::Approx(nearest.next_down()), false),
            Ordering::Greater => (Value::Approx(nearest), false),
        })
    }
}
