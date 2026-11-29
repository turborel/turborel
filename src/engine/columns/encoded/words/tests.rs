//! Unit tests of a dictionary's entries read as integers (`words.rs`).

use super::super::super::{Chunk, Fields};
use super::*;
use crate::value::{DataType, Decimal, Spelled, Value};

/// A type of integers of 18 digits.
const BIG: DataType = DataType::Exact { precision: 18, scale: 0, spelled: Spelled::Integer };

/// The rows of the chunk, and the numbers among them.
const ROWS: i64 = 400;
const NUMBERS: i64 = 40;

/// The number of row `n`, one of `NUMBERS`, 2^40 apart and the least
/// below zero, so that a dictionary holds them in fewer bits than a frame.
fn number(n: i64) -> i64 {
    (n.wrapping_mul(7) % NUMBERS).wrapping_mul(1 << 40).wrapping_sub(1 << 45)
}

/// Verifies: [DESIGN] a dictionary's entries, read as integers in one pass
/// of its offsets into one allocation, are its numbers. The entry of each
/// row's code is the number of the row, of a chunk of 400 rows of 40
/// numbers. A chunk that is not a dictionary gives none.
#[test]
fn a_dictionarys_entries_read_as_integers_are_its_numbers() {
    let fields = Fields::of(&BIG, (0..ROWS).map(|n| Value::Exact(Decimal::new(i128::from(number(n)), 0)))).unwrap();
    let bytes = fields.alone(&BIG, 0, (fields.len(), true)).unwrap();
    let chunk = Chunk::parse(&bytes).unwrap();
    assert!(matches!(chunk.body, Body::Dictionary { .. }), "a dictionary");
    let words = chunk.body.entry_words().unwrap();
    assert_eq!(words.len(), usize::try_from(NUMBERS).unwrap(), "an entry a number");
    assert_eq!(words.capacity(), words.len(), "one allocation of the entries' count");
    for n in 0..ROWS {
        let code = chunk.body.code(usize::try_from(n).unwrap()).unwrap();
        assert_eq!(words[usize::from(code)], number(n), "row {n}");
    }
    let plain = fields.alone(&BIG, 0, (fields.len(), false)).unwrap();
    let plain = Chunk::parse(&plain).unwrap();
    assert!(!matches!(plain.body, Body::Dictionary { .. }), "not a dictionary");
    assert_eq!(plain.body.entry_words(), None, "none of a chunk not a dictionary");
}
