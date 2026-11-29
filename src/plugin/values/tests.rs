//! Unit tests of the values of protocol 1. Each kind is written and read
//! back, malformed bytes are refused, and a program's value is stored in
//! its declared type (RULES.md R-TEST-1, R-TEST-2).

use super::*;
use crate::value::Spelled;

/// `v` written and read back.
fn again(v: &Value) -> Value {
    let mut out = Vec::new();
    put_value(&mut out, v).unwrap();
    let mut r = Reader::new(&out, "test");
    let read = value(&mut r).unwrap();
    r.finish().unwrap();
    read
}

/// Verifies: [EXTENSION] RULES.md D167. Null, truth values, exact and
/// approximate numbers, character and binary strings, arrays and rows
/// read back as written. A datetime crosses in its text form. A vector,
/// dense or sparse, crosses as a vector.
#[test]
fn values_read_back_as_written() {
    let plain = [
        Value::Null,
        Value::Bool(true),
        Value::Exact(Decimal::new(-12_345, 2)),
        Value::Approx(2.5),
        Value::Char("é and ü".into()),
        Value::Binary(Binary::new(vec![0, 255, 7])),
        Value::Array(vec![Value::Bool(false), Value::Null].into()),
        Value::Row(vec![Value::Char("a".into()), Value::Approx(1.0)].into()),
    ];
    for v in plain {
        assert_eq!(again(&v).to_string(), v.to_string(), "{v:?}");
    }
    let date = cast(Value::Char("2026-11-19".into()), &DataType::Date).unwrap();
    let Value::Char(text) = again(&date) else { panic!("a text form") };
    assert_eq!(text, "2026-11-19");
    for made in [
        Vector::dense(Element::Float32, vec![1.0_f64, 0.0_f64, -2.0_f64]),
        Vector::sparse(Element::Float64, 6, vec![(1, 3.0_f64), (4, -1.0_f64)]),
    ] {
        let v = value_of(made.unwrap().encode().unwrap());
        let read = again(&v);
        let (a, b) = (Vector::of(vector_of(&v).unwrap()), Vector::of(vector_of(&read).unwrap()));
        assert_eq!((a.values(), a.layout()), (b.values(), b.layout()));
    }
}

/// Verifies: [EXTENSION] RULES.md D167. Bytes of no value of protocol 1
/// are refused. A tag unknown is SQLSTATE 38T03. A value cut short is
/// 08006, as a message received ended early.
#[test]
fn malformed_values_are_refused() {
    let unknown = value(&mut Reader::received(&[11_u8], "test")).unwrap_err();
    assert_eq!(unknown.sqlstate().as_str(), "38T03");
    for cut in [&[EXACT, 1, 2][..], &[CHARACTER, 9, 0, 0, 0, b'a'], &[DENSE_VECTOR, 2, 0, 0, 0, 0]] {
        let read = value(&mut Reader::received(cut, "test")).unwrap_err();
        assert_eq!(read.sqlstate(), crate::error::SqlState::CONNECTION_FAILURE, "{cut:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md D169 [ISO/IEC 9075-2:2023 §9.2]. A
/// program's value is stored in its declared type. A string too long for
/// it is a data exception, and a text form is cast.
#[test]
fn values_are_stored_in_their_declared_type() {
    let int = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Integer };
    assert_eq!(stored(Value::Exact(Decimal::new(7, 0)), &int).unwrap().to_string(), "7");
    assert!(stored(Value::Char("too long".into()), &DataType::varying(3)).is_err());
    assert_eq!(stored(Value::Char("42".into()), &int).unwrap().to_string(), "42");
    assert!(stored(Value::Null, &int).unwrap().is_null());
}
