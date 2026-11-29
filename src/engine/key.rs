//! \[DESIGN\] Index keys as bytes (RULES.md D31). The values of a key's
//! columns are encoded so that comparing the bytes, as unsigned bytes from
//! the first, orders keys as SQL compares their values [X3.135-1986 §5.11].
//! A B-link tree so compares keys without decoding them.
//!
//! ```text
//! key:       each column's value, in order
//! NULL:      0x00 (before every value)
//! value:     0x01, then its type's key (`SqlType::encode_key`):
//!   exact:       the units at the column's scale as i64, or as i128 for a
//!                column of more than 18 digits, sign bit flipped,
//!                big-endian
//!   approximate: the IEEE-754 bits, all inverted if negative, else the
//!                sign bit set, big-endian (-0.0 as 0.0)
//!   character:   the UTF-8 of the value padded with spaces to the column's
//!                length [X3.135-1986 §5.11 GR5]
//!   varying:     the UTF-8 less its trailing spaces, in chunks, each with a
//!                marker of what follows (`value/types/varying.rs`)
//!   binary:      each octet, a 0 one escaped, then an end (`value/binary.rs`)
//!   datetime:    the instant in UTC as i64, sign bit flipped, big-endian
//!   interval:    the units as i128, sign bit flipped, big-endian
//!   others:      as each type writes it
//! ```
//!
//! Character strings compare in Unicode scalar order [X3.135-1986 §5.11 GR6,
//! implementor-defined], which is the order of their UTF-8 bytes. No value's
//! key is a prefix of another value's of its type, so the columns of a
//! composite key are simply concatenated, and a key is decoded again by its
//! columns' types (`decode_key`).
//!
//! A value compared with a column's keys need not be of the column's type.
//! It may be `1.555` against a column of scale 2, or a string longer than
//! the column. Its anchor (`anchor`) is a key beside it. Every other key
//! compares with the value as with the anchor, so only the anchor's own key
//! needs comparing with the value.

use crate::error::{Code, Result, SqlError};
use crate::value::types::{malformed, narrow_key, take};
use crate::value::{DataType, Value};

/// \[DESIGN\] Whether a value of type `t` is the same value decoded from
/// its key (`decode_key`), so an index-only scan may give it for the
/// column's (RULES.md D34).
///
/// An exact number at its column's scale is restored. So are a character
/// string padded to its column's length, a binary string, a DECFLOAT number
/// of one form, a truth value, a date, a time or timestamp of no time zone,
/// and an interval.
///
/// A varying string is not restored, as its key leaves out its trailing
/// spaces. Nor is an approximate number, as -0.0 has 0.0's key. Nor is a
/// time or timestamp of a time zone, whose key is the instant in UTC alone.
/// The constructed types and a plug-in's types are not restored either.
/// Nor is a large object, which no key holds, so an index-only scan never
/// gives one from a key.
pub fn restores(t: &DataType) -> bool {
    match t {
        DataType::Character { .. }
        | DataType::Exact { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Boolean
        | DataType::Date
        | DataType::Interval(_) => true,
        DataType::Time { zoned, .. } | DataType::Timestamp { zoned, .. } => !zoned,
        DataType::Distinct(d) => restores(&d.source),
        DataType::Varying { .. }
        | DataType::Approximate { .. }
        | DataType::Lob { .. }
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => false,
    }
}

/// The tags before a column's value.
const NULL: u8 = 0;
const PRESENT: u8 = 1;
/// The bytes an anchor's key is given room for at once. A number's or a
/// moment's key fits, with its tag. A long string's grows past them.
const ANCHOR_BYTES: usize = 16;

/// The least key, after `prefix`, of a column's value not null. Before it
/// are only the keys of a null there. No comparison selects those
/// [X3.135-1986 §5.11 GR2], and an index holds them only for a UNIQUE
/// NULLS NOT DISTINCT constraint [ISO/IEC 9075-2:2023 §11.7].
pub fn least_present(prefix: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(prefix.len().saturating_add(1));
    key.extend_from_slice(prefix);
    key.push(PRESENT);
    key
}

/// Appends the key of `values`, the values of columns of `types`, to `out`.
///
/// # Errors
///
/// SQLCODE -910 if there is not one value for each type, a value is not of
/// its column's type, or a string is longer than its column.
pub fn encode_key(values: &[Value], types: &[DataType], out: &mut Vec<u8>) -> Result<()> {
    if values.len() != types.len() {
        return Err(SqlError::new(Code::Api, format!("[DESIGN] a key of {} values for an index on {} columns", values.len(), types.len())));
    }
    for (value, data_type) in values.iter().zip(types) {
        encode_column(value, data_type, out)?;
    }
    Ok(())
}

/// Appends the key of the columns `columns` of `row`, of columns of
/// `types`, to `out`. It is the key `encode_key` makes of their values,
/// which are read in place (RULES.md D821).
///
/// # Errors
///
/// As `encode_key`, and SQLCODE -910 if `row` lacks a column.
pub fn encode_columns(row: &[Value], columns: &[usize], types: &[DataType], out: &mut Vec<u8>) -> Result<()> {
    if columns.len() != types.len() {
        return Err(SqlError::new(
            Code::Api,
            format!("[DESIGN] a key of {} columns for an index on {} columns", columns.len(), types.len()),
        ));
    }
    for (&column, data_type) in columns.iter().zip(types) {
        let value = row.get(column).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] a row has no column {column} of a key")))?;
        encode_column(value, data_type, out)?;
    }
    Ok(())
}

/// The key of one column. It is a tag, then its kind's key.
fn encode_column(value: &Value, data_type: &DataType, out: &mut Vec<u8>) -> Result<()> {
    if value.is_null() {
        out.push(NULL);
        return Ok(());
    }
    out.push(PRESENT);
    data_type.encode_key(value, out)
}

/// The values of the key `bytes`, of columns of `types`. A character value
/// comes back padded to its column's length.
///
/// # Errors
///
/// SQLCODE -916 if `bytes` is not a key of columns of `types`.
pub fn decode_key(bytes: &[u8], types: &[DataType]) -> Result<Vec<Value>> {
    let mut rest = bytes;
    let values = decode_front(&mut rest, types)?;
    if rest.is_empty() { Ok(values) } else { Err(malformed()) }
}

/// The values of the key at the start of `rest`, of columns of `types`,
/// with `rest` left after it. No key is a prefix of another of its columns'
/// types, so a key followed by other bytes reads back. An index whose
/// entries hold more than one key reads them so (`index/adjacency/keys.rs`).
///
/// # Errors
///
/// SQLCODE -916 if `rest` does not begin with a key of columns of `types`.
pub fn decode_front(rest: &mut &[u8], types: &[DataType]) -> Result<Vec<Value>> {
    types.iter().map(|t| decode_column(rest, t)).collect()
}

/// The value of one column, from the start of `rest`.
fn decode_column(rest: &mut &[u8], data_type: &DataType) -> Result<Value> {
    match take(rest, 1)? {
        [NULL] => Ok(Value::Null),
        [PRESENT] => data_type.decode_key(rest),
        _ => Err(malformed()),
    }
}

/// The key of a value's anchor, and whether it is the value's own key.
#[derive(Debug, PartialEq, Eq)]
pub struct Anchor {
    /// The key.
    pub key: Vec<u8>,
    /// Whether it is the key of the value itself, so that keys compare
    /// with the value as with it, its own included.
    pub exact: bool,
}

/// \[DESIGN\] The anchor of `value` among the keys of a column of
/// `data_type`, as the module's documentation describes. It is the key of
/// `value` if it is of the column's type. A number is rounded down at the
/// column's scale, within the bits its column's keys hold, or to the
/// greatest approximate or DECFLOAT value not above it. A string is cut to
/// the column's length. None for NULL or a value of another kind,
/// which every key must be compared with.
pub fn anchor(value: &Value, data_type: &DataType) -> Option<Anchor> {
    let mut key = Vec::with_capacity(ANCHOR_BYTES);
    let exact = anchor_into(value, data_type, &mut key)?;
    Some(Anchor { key, exact })
}

/// \[DESIGN\] As `anchor`, its key appended to `out`. A caller building a
/// key of several values keeps one `out` for them all. It returns whether
/// the anchor is exact. None means there is no anchor, and `out` is then to
/// be discarded. An integer of an integer column, as a key's value mostly
/// is, is written as it is, with no anchor made of it first (RULES.md D956).
pub fn anchor_into(value: &Value, data_type: &DataType, out: &mut Vec<u8>) -> Option<bool> {
    if let Some(word) = narrow_key(value, data_type) {
        out.push(PRESENT);
        out.extend_from_slice(&word);
        return Some(true);
    }
    anchored_into(value, data_type, out)
}

/// `anchor_into`, its anchor made by its type (`SqlType::anchor`).
fn anchored_into(value: &Value, data_type: &DataType, out: &mut Vec<u8>) -> Option<bool> {
    if value.is_null() {
        return None;
    }
    let (anchored, exact) = data_type.kind().anchor(value, data_type)?;
    encode_column(&anchored, data_type, out).ok()?;
    Some(exact)
}

// Unit tests that keys sort as SQL compares their values (RULES.md
// R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::*;
    use crate::value::Spelled;
    use crate::value::datetime::{Field, Moment};
    use crate::value::interval::{Interval, Qualifier};
    use crate::value::{Binary, Datetime, DecFloat, Decimal, MAX_DECFLOAT_PRECISION, compare};

    fn key(values: &[Value], types: &[DataType]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_key(values, types, &mut out).unwrap();
        out
    }

    /// Checks that every pair of `values`, of a column of `data_type`, has
    /// keys in the order SQL compares them, equal keys for equal values.
    fn keys_sort_as_values(data_type: &DataType, values: &[Value]) {
        for a in values {
            for b in values {
                let sql = compare(a, b).unwrap();
                let bytes = key(std::slice::from_ref(a), std::slice::from_ref(data_type))
                    .cmp(&key(std::slice::from_ref(b), std::slice::from_ref(data_type)));
                assert_eq!(bytes, sql, "{a:?} against {b:?}");
            }
        }
    }

    fn exact(units: i128, scale: u32) -> Value {
        Value::Exact(Decimal::new(units, scale))
    }

    /// Verifies: [X3.135-1986 §5.11]; [DESIGN] RULES.md D31, key encoding.
    /// Exact keys sort as their values, negatives first, at the extremes of
    /// 18 digits, with values of a smaller scale scaled to the column's.
    #[test]
    fn exact_keys_sort_as_numbers() {
        let values = [
            exact(-999_999_999_999_999_999, 2),
            exact(-1, 0),
            exact(-1, 2),
            exact(0, 0),
            exact(1, 2),
            exact(15, 1),
            exact(150, 2),
            exact(2, 0),
            exact(999_999_999_999_999_999, 2),
        ];
        keys_sort_as_values(&DataType::Exact { precision: 18, scale: 2, spelled: Spelled::Numeric }, &values);
    }

    /// Verifies: [X3.135-1986 §5.11]; [DESIGN] RULES.md D31, key encoding.
    /// Approximate keys sort as their values, from negative infinity to
    /// positive, with -0.0 and 0.0 as one key.
    #[test]
    fn approximate_keys_sort_as_numbers() {
        let values: [f64; 10] =
            [f64::NEG_INFINITY, -1e300, -2.5, -f64::MIN_POSITIVE, -0.0, 0.0, f64::MIN_POSITIVE, 1.0, 1e300, f64::INFINITY];
        keys_sort_as_values(&DataType::Approximate { precision: 53, spelled: Spelled::Float }, &values.map(Value::Approx));
    }

    /// Verifies: [X3.135-1986 §5.11 GR5, GR6]; [DESIGN] RULES.md D31, key
    /// encoding. Character keys sort as SQL compares strings, the shorter
    /// padded with spaces, in Unicode scalar order. The cases are empty
    /// strings, inner and trailing spaces, characters before the space, and
    /// characters of several bytes.
    #[test]
    fn character_keys_sort_as_padded_strings() {
        let values = ["", " ", "a", "a ", "a\u{1}", "a b", "ab", "abcd", "b", "é", "€", "\u{10FFFF}"];
        keys_sort_as_values(&DataType::character(4), &values.map(|s| Value::Char(s.into())));
    }

    /// Verifies: [DESIGN] RULES.md D31, key encoding. NULL sorts before every
    /// value. A composite key sorts by its first column, then its second.
    /// A key of the wrong number of values, of another type, or longer than
    /// its column is refused with SQLCODE -910.
    #[test]
    fn composite_keys_and_refusals() {
        let types = [DataType::character(2), DataType::Exact { precision: 4, scale: 0, spelled: Spelled::Numeric }];
        let k = |s: &str, n: i128| key(&[Value::Char(s.into()), exact(n, 0)], &types);
        assert_eq!(key(&[Value::Null, exact(9, 0)], &types).cmp(&k("", -9)), Ordering::Less);
        assert!(k("a", 9) < k("b", -9) && k("a", -1) < k("a", 1) && k("é", 0) > k("z", 0));
        let refused = |values: &[Value]| encode_key(values, &types, &mut Vec::new()).err().map(|e| e.code);
        assert_eq!(refused(&[Value::Char("a".into())]), Some(Code::Api));
        assert_eq!(refused(&[exact(1, 0), exact(1, 0)]), Some(Code::Api));
        assert_eq!(refused(&[Value::Char("abc".into()), exact(1, 0)]), Some(Code::Api));
    }

    /// Verifies: [DESIGN] RULES.md D31, key encoding. A key decodes to its
    /// values, strings padded to their column, -0.0 as 0.0 and NULL as NULL.
    /// Bytes that are not a key of the columns are refused with SQLCODE
    /// -916.
    #[test]
    fn keys_decode_to_their_values() {
        let types = [
            DataType::character(3),
            DataType::Exact { precision: 9, scale: 2, spelled: Spelled::Numeric },
            DataType::Approximate { precision: 53, spelled: Spelled::Float },
        ];
        for values in [
            [Value::Char("é€".into()), exact(-12_345, 2), Value::Approx(-2.5)],
            [Value::Null, exact(7, 0), Value::Approx(-0.0)],
            [Value::Char(String::new().into()), Value::Null, Value::Null],
        ] {
            let decoded = decode_key(&key(&values, &types), &types).unwrap();
            let shown = |v: &[Value]| v.iter().map(|v| format!("{:?}", v.norm())).collect::<Vec<_>>();
            assert_eq!(shown(&decoded), shown(&values));
        }
        assert_eq!(format!("{:?}", decode_key(&key(&[Value::Char("a".into())], &types[..1]), &types[..1]).unwrap()), "[Char(\"a  \")]");
        let k = key(&[Value::Char("ab".into()), exact(1, 0), Value::Approx(1.0)], &types);
        let cut = k[..k.len() - 1].to_vec();
        let longer = [k.as_slice(), &[0]].concat();
        // A word cut short, a byte too many, an unknown tag, a string not UTF-8.
        for (bad, columns) in [(cut, &types[..]), (longer, &types[..]), (vec![2], &types[..1]), (vec![1, 0xFF, 0xFE, 0x20], &types[..1])] {
            assert_eq!(decode_key(&bad, columns).err().map(|e| e.code), Some(Code::Corrupt), "{bad:?}");
        }
    }

    /// Verifies: [DESIGN] RULES.md D34, index-only scans. A value of each
    /// type `restores` says is restored, as a row holds it, decodes from its
    /// key to the same value. For each type it says is not, some value does
    /// not. Those are a varying string's trailing spaces, -0.0 and a time
    /// zone. A large object, which no key holds, is not restored either.
    #[test]
    fn restored_types_decode_to_their_values() {
        let day = |micros: i64, moment, zoned| Value::Datetime(Datetime { moment, utc: micros, zone: 0, zoned, precision: 2 });
        let qualifier = Qualifier::new(Field::Day, Field::Second, 2, 2);
        let restored = [
            (DataType::character(3), Value::Char("ab ".into())),
            (DataType::Exact { precision: 9, scale: 2, spelled: Spelled::Numeric }, exact(-12_345, 2)),
            (DataType::Binary { length: 4 }, Value::Binary(Binary::new(vec![0xA0, 0, 0, 1]))),
            (DataType::VarBinary { length: 16 }, Value::Binary(Binary::new(vec![0xFF, 0, 0x80]))),
            (DataType::Date, Value::Datetime(Datetime { moment: Moment::Date, utc: 86_400_000_000, zone: 0, zoned: false, precision: 0 })),
            (DataType::Time { precision: 2, zoned: false }, day(3_600_000_000, Moment::Time, false)),
            (DataType::Timestamp { precision: 2, zoned: false }, day(-1, Moment::Timestamp, false)),
            (DataType::Interval(qualifier), Value::Interval(Interval { units: -90_061_000_000, qualifier })),
        ];
        for (t, value) in restored {
            assert!(restores(&t), "{t:?}");
            assert_eq!(
                format!("{:?}", decode_key(&key(std::slice::from_ref(&value), std::slice::from_ref(&t)), &[t]).unwrap()),
                format!("{:?}", [value])
            );
        }
        let zoned = Value::Datetime(Datetime { moment: Moment::Time, utc: 0, zone: 60, zoned: true, precision: 2 });
        let lost = [
            (DataType::varying(4), Value::Char("ab ".into())),
            (DataType::Approximate { precision: 53, spelled: Spelled::Float }, Value::Approx(-0.0)),
            (DataType::Time { precision: 2, zoned: true }, zoned),
        ];
        for (t, value) in lost {
            assert!(!restores(&t), "{t:?}");
            assert_ne!(
                format!("{:?}", decode_key(&key(std::slice::from_ref(&value), std::slice::from_ref(&t)), &[t]).unwrap()),
                format!("{:?}", [value])
            );
        }
        assert!(!restores(&crate::vector::functions::CLOB_TYPE), "a large object");
    }

    /// Verifies: [X3.135-1986 §5.11]; [DESIGN] RULES.md D31, anchors. Every
    /// key other than a value's anchor compares with the value as with the
    /// anchor. A number of a finer scale is rounded down, and one beyond 64
    /// bits is held at the extremes. A string is cut to the column's length.
    /// NULL and values of another kind have none.
    #[test]
    fn anchors_order_keys_as_their_values() {
        let money = DataType::Exact { precision: 9, scale: 2, spelled: Spelled::Numeric };
        let keys: Vec<Value> = [-1_001, -1_000, -999, -1, 0, 1, 155, 156, 1_000].map(|u| exact(u, 2)).to_vec();
        check_anchors(
            &money,
            &keys,
            &[
                exact(1_555, 3),
                exact(-1_555, 3),
                exact(-10_001, 4),
                exact(1, 50),
                exact(-1, 50),
                exact(i128::MAX, 0),
                exact(i128::MIN, 0),
                exact(i128::MAX, 1),
                exact(155, 2),
                exact(15_500, 4),
            ],
        );
        let exactness = |value: &Value, data_type: &DataType| anchor(value, data_type).map(|a| a.exact);
        assert_eq!((exactness(&exact(15_500, 4), &money), exactness(&exact(15_501, 4), &money)), (Some(true), Some(false)));
        let short = DataType::character(3);
        let words: Vec<Value> = ["ab", "abc", "abd", "b"].map(|s| Value::Char(s.into())).to_vec();
        check_anchors(&short, &words, &["abcd", "abc   ", "aaaa", "zzzz", "ab", "abc"].map(|s| Value::Char(s.into())));
        let real = DataType::Approximate { precision: 53, spelled: Spelled::Float };
        assert_eq!(
            anchor(&Value::Approx(1.5), &real),
            Some(Anchor { key: key(&[Value::Approx(1.5)], std::slice::from_ref(&real)), exact: true })
        );
        for (value, data_type) in
            [(Value::Null, &money), (Value::Approx(f64::NAN), &money), (exact(1, 0), &short), (Value::Char("a".into()), &money)]
        {
            assert_eq!(anchor(&value, data_type), None, "{value:?}");
        }
    }

    /// 10^34 - 1, the greatest coefficient of DECFLOAT(34), and the one
    /// before it.
    const NINES: i128 = 9_999_999_999_999_999_999_999_999_999_999_999;
    const NINES_LESS_ONE: i128 = 9_999_999_999_999_999_999_999_999_999_999_998;
    /// 10^38 - 1, the greatest exact number of 38 digits.
    const MOST: i128 = 99_999_999_999_999_999_999_999_999_999_999_999_999;

    /// Checks that every key of `keys`, of a column of `data_type`, other
    /// than an inexact anchor's own compares with each of `probes` as with
    /// the probe's anchor.
    fn check_anchors(data_type: &DataType, keys: &[Value], probes: &[Value]) {
        for (k, probe) in probes.iter().flat_map(|p| keys.iter().map(move |k| (k, p))) {
            let at = anchor(probe, data_type).unwrap();
            let bytes = key(std::slice::from_ref(k), std::slice::from_ref(data_type));
            // Only an inexact anchor's own key may compare otherwise.
            if bytes != at.key || at.exact {
                assert_eq!(bytes.cmp(&at.key), compare(k, probe).unwrap(), "{k:?} against {probe:?}");
            }
        }
    }

    /// Verifies: [X3.135-1986 §5.11 GR4]; [DESIGN] RULES.md D31, anchors
    /// across kinds of number. An approximate number among exact keys is
    /// anchored at its exact value rounded down, an exact or DECFLOAT one
    /// among approximate keys at the greatest `f64` not above it, and an
    /// exact number of more digits than DECFLOAT holds among DECFLOAT keys
    /// at its floor, each inexact unless the value is the anchor's. A
    /// regression test: these had no anchor, or of DECFLOAT one rounded to
    /// nearest and called exact, which compared a 38-digit number equal to
    /// the DECFLOAT value it rounds to.
    #[test]
    fn anchors_cross_kinds_of_number() {
        let money = DataType::Exact { precision: 9, scale: 2, spelled: Spelled::Numeric };
        let keys: Vec<Value> = [-1_001, -156, -155, -1, 0, 1, 150, 154, 155, 156, 1_000].map(|u| exact(u, 2)).to_vec();
        let approximate = [
            1.555_f64,
            -1.555_f64,
            1.55_f64,
            -1.55_f64,
            1.5_f64,
            0.0_f64,
            -0.0_f64,
            1e300_f64,
            -1e300_f64,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        check_anchors(&money, &keys, &approximate.map(Value::Approx));
        let exactness = |value: &Value, data_type: &DataType| anchor(value, data_type).map(|a| a.exact);
        assert_eq!((exactness(&Value::Approx(1.5), &money), exactness(&Value::Approx(1.55), &money)), (Some(true), Some(false)));
        let double = DataType::Approximate { precision: 53, spelled: Spelled::Float };
        let floats = [-1e300_f64, -1.0_f64, 0.0_f64, 0.1_f64, 0.3_f64, 1.0_f64, 1e300_f64, f64::MAX, f64::INFINITY].map(Value::Approx);
        let huge = |sign: i128| Value::DecFloat(DecFloat::new(sign, 400, MAX_DECFLOAT_PRECISION).unwrap());
        let numbers = [
            exact(1, 1),
            exact(3, 1),
            exact(-1, 0),
            exact(1, 0),
            exact(i128::MAX, 0),
            exact(i128::MIN, 0),
            exact(1, 38),
            huge(1),
            huge(-1),
        ];
        check_anchors(&double, &floats, &numbers);
        assert_eq!((exactness(&exact(1, 0), &double), exactness(&exact(1, 1), &double)), (Some(true), Some(false)));
        let decfloat = DataType::DecFloat { precision: MAX_DECFLOAT_PRECISION };
        let d = |c: i128, e: i64| Value::DecFloat(DecFloat::new(c, e, MAX_DECFLOAT_PRECISION).unwrap());
        let wide = [d(-1, 38), d(-NINES, 4), d(NINES_LESS_ONE, 4), d(NINES, 4), d(1, 38), d(1, 0)];
        check_anchors(&decfloat, &wide, &[exact(MOST, 0), exact(-MOST, 0), exact(MOST, 4)]);
        assert_eq!(compare(&d(1, 38), &exact(MOST, 0)), Some(Ordering::Greater), "38 digits are not rounded to 34");
        assert_eq!(compare(&exact(MOST, 0), &d(NINES, 4)), Some(Ordering::Greater));
        assert_eq!(exactness(&exact(MOST, 0), &decfloat), Some(false));
    }

    /// Verifies: [DESIGN] RULES.md D956. An integer of an integer column
    /// is written as its key with no anchor made of it. It gives the key
    /// and exactness the anchor made by its type gives, appended after
    /// what the key holds already. The MC/DC of the shortcut takes (an exact
    /// number, of a column 64 bits hold, at its scale, within 64 bits)
    /// against a value of another kind, a wide column, another scale, and
    /// units past 64 bits, each made as before.
    #[test]
    fn an_integer_is_anchored_as_its_type_anchors_it() {
        let integer = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Numeric };
        let money = DataType::Exact { precision: 9, scale: 2, spelled: Spelled::Numeric };
        let wide = DataType::Exact { precision: 30, scale: 0, spelled: Spelled::Numeric };
        let past = i128::from(i64::MAX).checked_add(1).unwrap();
        let values = [
            exact(0, 0),
            exact(-1, 0),
            exact(7, 0),
            exact(i128::from(i64::MIN), 0),
            exact(i128::from(i64::MAX), 0),
            exact(past, 0),
            exact(-past - 1, 0),
            exact(155, 2),
            exact(1_555, 3),
            exact(20, 1),
            Value::Null,
            Value::Approx(1.0),
            Value::Char("a".into()),
        ];
        let mut taken = 0_usize;
        for data_type in [&integer, &money, &wide, &DataType::character(3)] {
            for value in &values {
                let (mut fast, mut made) = (vec![9_u8], vec![9_u8]);
                let exactness = anchor_into(value, data_type, &mut fast);
                assert_eq!(exactness, anchored_into(value, data_type, &mut made), "{value:?} of {data_type:?}");
                if exactness.is_some() {
                    assert_eq!(fast, made, "{value:?} of {data_type:?}");
                }
                taken = taken.saturating_add(usize::from(narrow_key(value, data_type).is_some()));
            }
        }
        assert_eq!(taken, 6, "the integers of 64 bits at scale 0, and 155 at scale 2");
    }
}
