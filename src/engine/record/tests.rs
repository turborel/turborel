//! Unit tests of the record format. Rows read back as written, any column
//! alone, values out of line, and malformed records refused (RULES.md
//! R-TEST-1, R-TEST-2).

use super::*;
use crate::value::Decimal;
use crate::value::Spelled;

mod wide;

fn exact(units: i128, scale: u32) -> Value {
    Value::Exact(Decimal::new(units, scale))
}

/// Ten columns, exact, approximate and CHARACTER, so the null bitmap takes
/// two bytes.
fn types() -> Vec<DataType> {
    let mut t = vec![
        DataType::Exact { precision: 18, scale: 0, spelled: Spelled::Numeric },
        DataType::character(5),
        DataType::Approximate { precision: 53, spelled: Spelled::Float },
        DataType::Exact { precision: 6, scale: 2, spelled: Spelled::Numeric },
        DataType::character(3),
    ];
    t.extend(t.clone());
    t
}

fn row() -> Row {
    let mut r = vec![
        exact(-999_999_999_999_999_999, 0),
        Value::Char("ab   ".into()),
        Value::Approx(-1.5),
        exact(12345, 2),
        Value::Char("é  ".into()),
    ];
    r.extend([Value::Null, Value::Char("     ".into()), Value::Approx(f64::INFINITY), Value::Null, Value::Char("xyz".into())]);
    r
}

fn shown(row: &Row) -> Vec<String> {
    row.iter().map(|v| format!("{v:?}")).collect()
}

/// Verifies: [DESIGN] RULES.md D31, record format. A row of exact,
/// approximate and CHARACTER columns, NULLs among them, reads back as
/// written. It does so whole, column by column, or as only the columns asked
/// for, with the others NULL. Character strings are stored without their
/// trailing spaces and read back padded to their column's length.
#[test]
fn rows_read_back_as_written() {
    let format = RecordFormat::new(&types());
    let mut bytes = Vec::new();
    format.encode(&row(), &mut bytes).unwrap();
    assert_eq!(shown(&format.decode(&bytes).unwrap()), shown(&row()));
    for (i, value) in row().iter().enumerate() {
        assert_eq!(format!("{:?}", format.column(&bytes, i).unwrap()), format!("{value:?}"), "column {i}");
    }
    let some = format.decode_columns(&bytes, &[1, 3]).unwrap();
    assert_eq!(some.iter().filter(|v| !v.is_null()).count(), 2);
    assert_eq!((format!("{:?}", some[1]), format!("{:?}", some[3])), (format!("{:?}", row()[1]), format!("{:?}", row()[3])));
    // Header, two bytes of bitmap, six numbers, four ends, and "ab", "é"
    // and "xyz", with no trailing spaces stored.
    assert_eq!(bytes.len(), 1 + 2 + 6 * 8 + 4 * 4 + 2 + 2 + 3);
    let empty = RecordFormat::new(&[]);
    let mut none = Vec::new();
    empty.encode(&vec![], &mut none).unwrap();
    assert!(empty.decode(&none).unwrap().is_empty());
}

/// Verifies: [DESIGN] RULES.md D31, record format. An exact value is
/// stored at its column's scale, and a value of a smaller scale is scaled
/// up. A value with digits beyond the scale, with more digits than its
/// column holds, or of another type is refused with SQLCODE -910. So is a
/// row of the wrong number of values.
#[test]
fn values_must_be_of_their_columns_types() {
    let format = RecordFormat::new(&[DataType::Exact { precision: 6, scale: 2, spelled: Spelled::Numeric }]);
    let mut bytes = Vec::new();
    format.encode(&vec![exact(5, 0)], &mut bytes).unwrap();
    assert_eq!(format!("{:?}", format.column(&bytes, 0).unwrap()), format!("{:?}", exact(500, 2)));
    for bad in [exact(1, 3), exact(i128::MAX, 0), Value::Char("1".into()), Value::Approx(1.0)] {
        assert_eq!(format.encode(&vec![bad.clone()], &mut Vec::new()).err().map(|e| e.code), Some(Code::Api), "{bad:?}");
    }
    assert_eq!(format.encode(&vec![], &mut Vec::new()).err().map(|e| e.code), Some(Code::Api));
    let chars = RecordFormat::new(&[DataType::character(2)]);
    assert_eq!(chars.encode(&vec![Value::Exact(Decimal::new(1, 0))], &mut Vec::new()).err().map(|e| e.code), Some(Code::Api));
}

/// Values out of line, kept in `store` by the index of their place in it.
fn spill(format: &RecordFormat, row: &Row, spill: Spill, store: &mut Vec<(usize, Vec<u8>)>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    format.encode_spilling(row, spill, &mut bytes, |column, value| {
        let at = store.len();
        store.push((column, value.to_vec()));
        Ok(u64::try_from(at).unwrap())
    })?;
    Ok(bytes)
}

/// Verifies: [DESIGN] RULES.md D31, values out of line. A character
/// value longer than the threshold is stored out of line. The record holds
/// a reference, which is where and how long. One at the threshold stays
/// in line. Reading the row
/// fetches the value and pads it again. Reading other columns fetches
/// nothing. `outside` lists the references. A reader without a store is
/// refused with SQLCODE -910, and a fetched value of another length with
/// SQLCODE -916.
#[test]
fn long_values_go_out_of_line() {
    let format = RecordFormat::new(&[
        DataType::Exact { precision: 4, scale: 0, spelled: Spelled::Numeric },
        DataType::character(100),
        DataType::character(100),
    ]);
    let long = format!("{}{}", "é".repeat(10), "x".repeat(30));
    let row = vec![exact(1, 0), Value::Char(format!("{long:<100}").into()), Value::Char(format!("{:<100}", "short").into())];
    let mut store = Vec::new();
    let bytes = spill(&format, &row, Spill { threshold: 5, most: 1000 }, &mut store).unwrap();
    assert_eq!(store, [(1, long.as_bytes().to_vec())], "\"short\" is at the threshold, so stays");
    // Header, bitmap, a number and two ends. Then the reference of 8 + 4
    // bytes, and then "short".
    assert_eq!(bytes.len(), 1 + 1 + 8 + 2 * 4 + 12 + 5);
    let mut fetch = |r: Reference| Ok(store[usize::try_from(r.at).unwrap()].1.clone());
    assert_eq!(shown(&format.decode_with(&bytes, &mut fetch).unwrap()), shown(&row));
    let mut none = |r: Reference| -> Result<Vec<u8>> { panic!("fetched {r:?}") };
    assert_eq!(format!("{:?}", format.decode_columns_with(&bytes, &[0, 2], &mut none).unwrap()[2]), format!("{:?}", row[2]));
    assert_eq!(format.outside(&bytes).unwrap(), [Reference { column: 1, at: 0, length: long.len() }]);
    assert_eq!(format.decode(&bytes).err().map(|e| e.code), Some(Code::Api));
    let mut short = |_: Reference| Ok(b"too short".to_vec());
    assert_eq!(format.column_with(&bytes, 1, &mut short).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] RULES.md D31, values out of line. A record longer
/// than the most a row may take has its longest values moved out of
/// line, longest first, until it fits, though they are under the
/// threshold. Values no longer than a reference are never moved. A row
/// that cannot fit even so is refused with SQLCODE -900. A store's
/// error is the encoding's.
#[test]
fn rows_too_long_move_their_longest_values_out() {
    let format = RecordFormat::new(&[DataType::character(200), DataType::character(200), DataType::character(20)]);
    let row = vec![Value::Char("a".repeat(100).into()), Value::Char("b".repeat(150).into()), Value::Char("c".repeat(20).into())];
    let mut store = Vec::new();
    let bytes = spill(&format, &row, Spill { threshold: 1000, most: 180 }, &mut store).unwrap();
    assert_eq!(store.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [1], "the longest, 150, was enough");
    assert!(bytes.len() <= 180);
    store.clear();
    spill(&format, &row, Spill { threshold: 1000, most: 100 }, &mut store).unwrap();
    assert_eq!(store.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [0, 1], "then the next longest; 20 bytes never");
    let refused = spill(&format, &row, Spill { threshold: 1000, most: 30 }, &mut Vec::new());
    assert_eq!(refused.err().map(|e| e.code), Some(Code::Unsupported));
    let failing =
        format.encode_spilling(&row, Spill { threshold: 10, most: 1000 }, &mut Vec::new(), |_, _| Err(SqlError::new(Code::Io, "disk")));
    assert_eq!(failing.err().map(|e| e.code), Some(Code::Io));
}

/// Verifies: [DESIGN] RULES.md D31, values out of line. A value is
/// measured by the bytes its record holds, whatever its type. A VARCHAR
/// value of trailing spaces, kept with them, and a BINARY VARYING value go
/// out of line past the threshold. A record they would make longer than
/// the most a row may take has them moved out. Each reads back as written.
#[test]
fn values_of_every_varying_type_are_measured() {
    let format = RecordFormat::new(&[DataType::varying(1000), DataType::VarBinary { length: 8000 }]);
    let row = vec![Value::Char(format!("{:<300}", "x").into()), Value::Binary(crate::value::Binary::new(vec![0xAB; 300]))];
    let mut store = Vec::new();
    let bytes = spill(&format, &row, Spill { threshold: 100, most: 4000 }, &mut store).unwrap();
    assert_eq!(store.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [0, 1], "both past the threshold");
    let mut fetch = |r: Reference| Ok(store[usize::try_from(r.at).unwrap()].1.clone());
    assert_eq!(shown(&format.decode_with(&bytes, &mut fetch).unwrap()), shown(&row));
    let mut kept = Vec::new();
    let fitted = spill(&format, &row, Spill { threshold: 4000, most: 400 }, &mut kept).unwrap();
    assert!(fitted.len() <= 400, "{} bytes", fitted.len());
}

/// Verifies: [DESIGN] RULES.md D31, values out of line. A reference is
/// where the value is and how long, twelve bytes. One shorter or longer is
/// refused with SQLCODE -916.
#[test]
fn malformed_references_are_refused() {
    let code = |field: &[u8]| reference(field, 0).err().map(|e| e.code);
    assert_eq!(code(&[0; 11]), Some(Code::Corrupt));
    assert_eq!(code(&[0; 13]), Some(Code::Corrupt));
    assert!(reference(&[0; 12], 0).is_ok());
}

/// Verifies: [DESIGN] RULES.md D31, record format. Bytes that are not a
/// record of the format are refused with SQLCODE -916. The cases are too
/// short, of another header, an end past the record, characters that are
/// not UTF-8 or longer than their column, and a column that does not exist.
#[test]
fn malformed_records_are_refused() {
    let format = RecordFormat::new(&[DataType::Exact { precision: 4, scale: 0, spelled: Spelled::Numeric }, DataType::character(2)]);
    let mut bytes = Vec::new();
    format.encode(&vec![exact(7, 0), Value::Char("ab".into())], &mut bytes).unwrap();
    let corrupt = |b: &[u8]| format.decode(b).err().map(|e| e.code);
    assert_eq!(corrupt(&bytes[..bytes.len() - 3]), Some(Code::Corrupt), "too short");
    let mut header = bytes.clone();
    header[0] = 9;
    assert_eq!(corrupt(&header), Some(Code::Corrupt));
    let mut end = bytes.clone();
    let ends = 1 + 1 + 8;
    end[ends] = 200;
    assert_eq!(corrupt(&end), Some(Code::Corrupt), "an end past the record");
    let mut utf8 = bytes.clone();
    let last = utf8.len() - 1;
    utf8[last] = 0xFF;
    assert_eq!(corrupt(&utf8), Some(Code::Corrupt));
    let mut long = bytes.clone();
    long[ends] = 3;
    long.push(b'c');
    assert_eq!(corrupt(&long), Some(Code::Corrupt), "three characters in a column of two");
    assert_eq!(format.column(&bytes, 2).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [DESIGN] RULES.md D751. Of the columns asked for, each is
/// decoded once however often it is named, and its value out of line is
/// fetched once. One named that is not a column of the record is passed
/// over. The others are NULL.
#[test]
fn columns_asked_for_are_decoded_once() {
    let format = RecordFormat::new(&[DataType::character(100), DataType::character(3)]);
    let long = "x".repeat(40);
    let row = vec![Value::Char(format!("{long:<100}").into()), Value::Char("ab ".into())];
    let mut store = Vec::new();
    let bytes = spill(&format, &row, Spill { threshold: 5, most: 1000 }, &mut store).unwrap();
    let mut fetched = 0_u32;
    let mut fetch = |r: Reference| {
        fetched += 1_u32;
        Ok(store[usize::try_from(r.at).unwrap()].1.clone())
    };
    let read = format.decode_columns_with(&bytes, &[0_usize, 0, 7, 0], &mut fetch).unwrap();
    assert_eq!(fetched, 1_u32, "fetched once");
    assert_eq!(shown(&read), shown(&vec![row[0].clone(), Value::Null]));
    assert_eq!(shown(&format.decode_columns(&bytes, &[1, 1]).unwrap()), shown(&vec![Value::Null, row[1].clone()]));
}

/// Verifies: [DESIGN] RULES.md D31, record format. A record is written
/// into the buffer given, after what it holds, so records follow one
/// another and each reads back alone. A row whose value is not of its
/// column's type, past columns already written, is refused (SQLCODE
/// -910) and leaves the buffer as it was.
#[test]
fn records_are_appended_and_a_failed_one_leaves_none() {
    let format = RecordFormat::new(&types());
    let mut out = vec![7_u8];
    format.encode(&row(), &mut out).unwrap();
    let first = out.len();
    format.encode(&row(), &mut out).unwrap();
    assert_eq!(out.first(), Some(&7_u8));
    assert_eq!(shown(&format.decode(&out[1..first]).unwrap()), shown(&row()));
    assert_eq!(shown(&format.decode(&out[first..]).unwrap()), shown(&row()));
    let mut wrong = row();
    wrong[9] = Value::Approx(1.0);
    let before = out.clone();
    assert_eq!(format.encode(&wrong, &mut out).err().map(|e| e.code), Some(Code::Api));
    assert_eq!(out, before, "nothing of the refused record left");
}

/// Verifies: [DESIGN] RULES.md D31. A record kept whole is written in line
/// at once (`record/inline.rs`). The bytes of a record none of whose values
/// goes out of line are those `encode` writes, after what the buffer holds.
/// One exactly as long as the most a row may take stays whole. One a byte
/// longer is measured, and refused as none of its values is long enough to
/// move out (SQLCODE -900). A value one byte past the threshold goes out,
/// and one at it stays. A value not of its column's type leaves the buffer
/// as it was.
#[test]
fn records_kept_whole_are_written_in_line() {
    let format = RecordFormat::new(&types());
    let mut whole = Vec::new();
    format.encode(&row(), &mut whole).unwrap();
    let mut store = Vec::new();
    let most = whole.len();
    assert_eq!(spill(&format, &row(), Spill { threshold: 5, most }, &mut store).unwrap(), whole);
    assert_eq!(store.len(), 0, "nothing out of line");
    let shorter = spill(&format, &row(), Spill { threshold: 5, most: most - 1 }, &mut store);
    assert_eq!(shorter.err().map(|e| e.code), Some(Code::Unsupported), "a byte too long, and no value long enough to move out");
    assert_eq!(spill(&format, &row(), Spill { threshold: 3, most: 1000 }, &mut store).unwrap(), whole, "\"xyz\" at the threshold");
    assert_eq!(store.len(), 0);
    spill(&format, &row(), Spill { threshold: 2, most: 1000 }, &mut store).unwrap();
    assert_eq!(store, [(9, b"xyz".to_vec())], "\"xyz\" a byte past it; \"ab\" and \"é\" at it");
    let mut out = vec![9_u8];
    let mut wrong = row();
    wrong[3] = Value::Char("x".into());
    let refused = format.encode_spilling(&wrong, Spill { threshold: 5, most: 1000 }, &mut out, |_, _| Ok(0));
    assert_eq!(refused.err().map(|e| e.code), Some(Code::Api));
    assert_eq!(out, [9_u8], "nothing of the refused record left");
}

/// Verifies: [DESIGN] RULES.md D862. The columns listed are appended in
/// the order listed, after what the row already held. One named twice is
/// given twice, and one the record lacks is NULL. No other column is given.
/// A record of another format leaves the row as it was.
#[test]
fn listed_columns_are_appended_in_their_order() {
    let format = RecordFormat::new(&types());
    let mut bytes = Vec::new();
    format.encode(&row(), &mut bytes).unwrap();
    let mut out = vec![exact(7, 0)];
    format.decode_listed_with(&bytes, &[9, 3, 5, 1, 3, 40], &mut not_fetched, &mut out).unwrap();
    let whole = row();
    let expected = vec![exact(7, 0), whole[9].clone(), whole[3].clone(), Value::Null, whole[1].clone(), whole[3].clone(), Value::Null];
    assert_eq!(shown(&out), shown(&expected));
    assert_eq!(format.decode_listed_with(&[9, 9], &[0], &mut not_fetched, &mut out).err().map(|e| e.code), Some(Code::Corrupt));
    assert_eq!(out.len(), 7, "as it was");
}

/// Verifies: [DESIGN] RULES.md D31, values out of line. A reference holds
/// its value's length as a `u32`. A value longer than that is refused with
/// SQLCODE -900 and is not cut to `u32::MAX`. This is a regression test.
/// The length was cut, so a value past 4 GiB would read back short.
#[test]
fn a_value_too_long_for_its_reference_is_refused() {
    assert_eq!(reference_length(7).unwrap(), 7);
    assert_eq!(reference_length(usize::try_from(u32::MAX).unwrap()).unwrap(), u32::MAX);
    if let Some(past) = usize::try_from(u32::MAX).unwrap().checked_add(1) {
        assert_eq!(reference_length(past).err().map(|e| e.code), Some(Code::Unsupported));
    }
}
