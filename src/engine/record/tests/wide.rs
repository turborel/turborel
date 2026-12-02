//! Unit tests of columns of one width past `IN_PLACE_MOST`, placed with
//! those of varying width so they may go out of line (RULES.md D1608), and
//! of records of columns drawn at random, each read back as written.

use super::super::{IN_PLACE_MOST, Place, REFERENCE, RecordFormat, Reference, Spill};
use super::{shown, spill};
use crate::error::{Code, Result};
use crate::hash::xxhash::xxh3_64_words;
use crate::storage::Row;
use crate::value::{Binary, DataType, Decimal, Spelled, Value};
use crate::vector::{Element, Layout, Shape, Vector, typed};

/// The spill of a table in pages of the default size, 8 KiB.
const DEFAULT_PAGE: Spill = Spill { threshold: 2031, most: 1964 };
/// The spill of a table in pages of the smallest size, 4 KiB.
const SMALLEST_PAGE: Spill = Spill { threshold: 1007, most: 940 };

/// VECTOR(`dims`, `element`), dense.
fn vector_type(dims: u32, element: Element) -> DataType {
    typed(Shape { dims: Some(dims), element: Some(element), layout: Some(Layout::Dense) }).unwrap()
}

/// A dense vector of `dims` small whole numbers of `element`, of `seed`.
fn vector(dims: u32, element: Element, seed: u64) -> Value {
    let values = (0..u64::from(dims)).map(|d| f64::from(u8::try_from(xxh3_64_words(&[seed, d], 0) % 200).unwrap()) - 100.0_f64).collect();
    Vector::dense(element, values).unwrap().value().unwrap()
}

/// The fetch of a store `spill` filled.
fn fetching(store: &[(usize, Vec<u8>)]) -> impl FnMut(Reference) -> Result<Vec<u8>> + '_ {
    |r: Reference| Ok(store[usize::try_from(r.at).unwrap()].1.clone())
}

/// Verifies: [DESIGN] RULES.md D1608. A column of one width no wider than
/// `IN_PLACE_MOST` is placed in the fixed part, and one a byte wider with
/// those of varying width, BINARY and VECTOR alike. A row of VECTOR(768,
/// FLOAT32), VECTOR(1536, FLOAT16) and VECTOR(4096, FLOAT32), longer than
/// a row may take, is kept with each long vector out of line, the short
/// vector and the BINARY strings in line, and reads back as written, whole
/// and column by column.
///
/// Regression (RULES.md R-TEST-7). Every dense vector of fixed dimensions
/// was placed in the fixed part, so a row of one past about 490
/// dimensions of FLOAT32 was refused with SQLCODE -900.
#[test]
fn wide_columns_of_one_width_go_out_of_line_d1608() {
    let width = u32::try_from(IN_PLACE_MOST).unwrap();
    let types = [
        DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer },
        DataType::Binary { length: width },
        DataType::Binary { length: width + 1 },
        vector_type(3, Element::Float32),
        vector_type(768, Element::Float32),
        vector_type(1536, Element::Float16),
        vector_type(4096, Element::Float32),
        vector_type(width - 1, Element::Int8),
        vector_type(width, Element::Int8),
    ];
    let format = RecordFormat::new(&types);
    let placed: Vec<bool> = format.places.iter().map(|p| matches!(p, Place::Fixed(..))).collect();
    assert_eq!(placed, [true, true, false, true, false, false, false, true, false]);
    let row: Row = vec![
        Value::Exact(Decimal::new(7, 0)),
        Value::Binary(Binary::new(vec![1; IN_PLACE_MOST])),
        Value::Binary(Binary::new(vec![2; IN_PLACE_MOST + 1])),
        vector(3, Element::Float32, 1),
        vector(768, Element::Float32, 2),
        vector(1536, Element::Float16, 3),
        vector(4096, Element::Float32, 4),
        vector(width - 1, Element::Int8, 5),
        vector(width, Element::Int8, 6),
    ];
    let mut store = Vec::new();
    let bytes = spill(&format, &row, DEFAULT_PAGE, &mut store).unwrap();
    assert_eq!(store.iter().map(|(c, _)| *c).collect::<Vec<_>>(), [4, 5, 6], "the three past the threshold");
    assert!(bytes.len() <= DEFAULT_PAGE.most, "{} bytes", bytes.len());
    assert_eq!(shown(&format.decode_with(&bytes, &mut fetching(&store)).unwrap()), shown(&row));
    for (i, value) in row.iter().enumerate() {
        let read = format.column_with(&bytes, i, &mut fetching(&store)).unwrap();
        assert_eq!(format!("{read:?}"), format!("{value:?}"), "column {i}");
        assert_eq!(format.inline(&bytes, i).unwrap(), !(4..=6).contains(&i), "column {i}");
    }
}

/// Verifies: [DESIGN] RULES.md D1608. A vector of a width placed as
/// varying, VECTOR(384, FLOAT32), stays in line while its row fits, goes
/// out of line when a longer text makes the row too long, the longest
/// value moving first, and comes back in line when the text is short
/// again, reading back as written each time.
#[test]
fn a_wide_vector_goes_out_of_line_and_back_as_its_row_needs_d1608() {
    let format = RecordFormat::new(&[vector_type(384, Element::Float32), DataType::varying(2000)]);
    for (text, outside) in [(100, false), (1000, true), (10, false)] {
        let row = vec![vector(384, Element::Float32, 9), Value::Char("t".repeat(text).into())];
        let mut store = Vec::new();
        let bytes = spill(&format, &row, DEFAULT_PAGE, &mut store).unwrap();
        assert_eq!(store.iter().map(|(c, _)| *c).collect::<Vec<_>>(), if outside { vec![0] } else { vec![] }, "a text of {text}");
        assert_eq!(shown(&format.decode_with(&bytes, &mut fetching(&store)).unwrap()), shown(&row));
    }
}

/// A column type drawn by `draw`: numbers, strings of fixed and varying
/// length, BINARY strings and dense vectors, of widths each side of
/// `IN_PLACE_MOST` and of the thresholds.
fn drawn_type(draw: &mut impl FnMut(u64) -> u64) -> DataType {
    const LENGTHS: [u32; 7] = [1, 16, 470, 471, 472, 1000, 3000];
    const DIMS: [u32; 8] = [1, 3, 117, 118, 384, 768, 1536, 4096];
    const ELEMENTS: [Element; 3] = [Element::Float32, Element::Float16, Element::Int8];
    let pick = |n: u64, len: usize| usize::try_from(n.checked_rem(u64::try_from(len).unwrap()).unwrap()).unwrap();
    let length = LENGTHS[pick(draw(1), LENGTHS.len())];
    match draw(2) % 6 {
        0 => DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer },
        1 => DataType::Approximate { precision: 53, spelled: Spelled::Float },
        2 => DataType::character(length),
        3 => DataType::varying(length),
        4 => DataType::Binary { length },
        _ => vector_type(DIMS[pick(draw(3), DIMS.len())], ELEMENTS[pick(draw(4), ELEMENTS.len())]),
    }
}

/// A value of `t` drawn by `draw`, NULL one time in ten.
fn drawn_value(t: &DataType, draw: &mut impl FnMut(u64) -> u64) -> Value {
    if draw(5).is_multiple_of(10) {
        return Value::Null;
    }
    let n = draw(6);
    let char_of = |len: u32, pad: bool| {
        let take = usize::try_from(u64::from(len).min(n % 3001)).unwrap();
        let s = "x".repeat(take);
        Value::Char(if pad { format!("{s:<width$}", width = usize::try_from(len).unwrap()) } else { s }.into())
    };
    if let Some((dims, element)) = crate::vector::fixed_shape(t) {
        vector(dims, element, n)
    } else if let DataType::Character { length, .. } = t {
        char_of(*length, true)
    } else if let DataType::Varying { length, .. } = t {
        char_of(*length, false)
    } else if let DataType::Binary { length } = t {
        Value::Binary(Binary::new(vec![7; usize::try_from(*length).unwrap()]))
    } else if matches!(t, DataType::Approximate { .. }) {
        Value::Approx(f64::from(u16::try_from(n % 1000).unwrap()))
    } else {
        Value::Exact(Decimal::new(i128::from(n % 1000), 0))
    }
}

/// Verifies: [DESIGN] RULES.md D31, D1608. Rows of one to twelve columns
/// drawn from a fixed seed, of numbers, strings, BINARY strings and
/// vectors of widths each side of `IN_PLACE_MOST`, NULLs among them, are
/// encoded for pages of the default size and of the smallest. Each record
/// kept is no longer than a row may take and reads back as written, whole
/// and column by column. A row is refused, SQLCODE -900, only when it
/// could not fit with every value longer than a reference out of line.
#[test]
fn records_of_random_columns_read_back_as_written() {
    for case in 0..400_u64 {
        let mut draws = 0_u64;
        let mut draw = |what: u64| {
            draws += 1;
            xxh3_64_words(&[case, draws, what], 0)
        };
        let count = 1 + usize::try_from(draw(0) % 12).unwrap();
        let types: Vec<DataType> = (0..count).map(|_| drawn_type(&mut draw)).collect();
        let row: Row = types.iter().map(|t| drawn_value(t, &mut draw)).collect();
        let format = RecordFormat::new(&types);
        // The record with every value longer than a reference out of line.
        let fewest = format.places.iter().zip(&types).zip(&row).fold(format.variable_at(), |n, ((place, t), v)| {
            let varying = matches!(place, Place::Variable(_)) && !v.is_null();
            n + if varying { t.encode_record(v).unwrap().len().min(REFERENCE) } else { 0 }
        });
        for limits in [DEFAULT_PAGE, SMALLEST_PAGE] {
            let mut store = Vec::new();
            match spill(&format, &row, limits, &mut store) {
                Ok(bytes) => {
                    assert!(bytes.len() <= limits.most, "case {case}: {} bytes", bytes.len());
                    assert_eq!(shown(&format.decode_with(&bytes, &mut fetching(&store)).unwrap()), shown(&row), "case {case}");
                    for (i, value) in row.iter().enumerate() {
                        let read = format.column_with(&bytes, i, &mut fetching(&store)).unwrap();
                        assert_eq!(format!("{read:?}"), format!("{value:?}"), "case {case}, column {i}");
                    }
                }
                Err(e) => {
                    assert_eq!(e.code, Code::Unsupported, "case {case}: {e}");
                    assert!(fewest > limits.most, "case {case}: refused, yet {fewest} bytes would do");
                }
            }
        }
    }
}
