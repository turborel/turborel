//! Unit tests of the spans cuts make and the rows keys cut at.

use super::*;

/// A cut at `row`.
fn at(row: RowId) -> Vec<u8> {
    row.to_be_bytes().to_vec()
}

/// Verifies: [DESIGN] RULES.md D1578. Cuts make one more part than they
/// are, part n the rows above cut n-1 up to cut n, that row included, the
/// first from row 0 and the last to the last number. The boundaries: no
/// cut, a cut at row 0, and cuts at the last row and the last a number
/// holds, past which no row is.
#[test]
fn cuts_make_spans_of_whole_rows() {
    assert_eq!(spans(&[]).unwrap(), vec![Some(WHOLE)]);
    let made = spans(&[at(0), at(9)]).unwrap();
    assert_eq!(made, vec![Some((0, last_of(0))), Some((first_of(1), last_of(9))), Some((first_of(10), DocNo::MAX))]);
    let last = spans(&[at(5), at(RowId::MAX)]).unwrap();
    assert_eq!(last, vec![Some((0, last_of(5))), Some((first_of(6), DocNo::MAX)), None], "no row past the last");
    let most = spans(&[at(MOST_ROW)]).unwrap();
    assert_eq!(most, vec![Some((0, DocNo::MAX)), None], "no row past the last a number holds");
}

/// Verifies: [DESIGN] RULES.md D1578, R-ERR-2. Cuts that do not ascend,
/// or one not a row's bytes, are refused.
///
/// MC/DC of `spans`' refusal, whether every cut is a row's bytes and the
/// cuts ascend: a cut of seven bytes against eight is the first's pair,
/// and two equal cuts against two ascending the second's.
#[test]
fn cuts_not_ascending_or_not_rows_are_refused() {
    assert_eq!(spans(&[vec![0; 7]]), None, "seven bytes");
    assert!(spans(&[vec![0; 8]]).is_some(), "eight bytes");
    assert_eq!(spans(&[at(4), at(4)]), None, "equal");
    assert_eq!(spans(&[at(4), at(3)]), None, "falling");
    assert!(spans(&[at(3), at(4)]).is_some(), "ascending");
}

/// Verifies: [DESIGN] RULES.md D1578. A key cuts at the row of the eight
/// bytes after its prefix, those cut short read as 0, a number's shifted
/// past its sequence and a row's as they are, and a key not under the
/// prefix at none.
#[test]
fn a_key_cuts_at_the_row_after_its_prefix() {
    let mut key = vec![b'N'];
    key.extend_from_slice(&first_of(0x0102).to_be_bytes());
    assert_eq!(row_at(&key, b"N", SEQUENCE_BITS), Some(0x0102), "a number");
    let mut row = vec![b'D'];
    row.extend_from_slice(&0x0102_u64.to_be_bytes());
    assert_eq!(row_at(&row, b"D", 0), Some(0x0102), "a row");
    assert_eq!(row_at(&[b'N', 1, 2], b"N", SEQUENCE_BITS), Some(0x0102_u64 << 32_u32), "cut short");
    assert_eq!(row_at(&[b'D', 1, 2], b"D", 0), Some(0x0102_u64 << 48_u32), "a row cut short");
    assert_eq!(row_at(b"N", b"N", SEQUENCE_BITS), Some(0));
    assert_eq!(row_at(&key, b"D", 0), None, "another prefix");
}
