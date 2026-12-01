//! Unit tests of document numbers by row. They sort as their rows do, read
//! back as written whole and after another in a block, at the extremes of
//! rows and sequences, and refuse bytes cut short (RULES.md D1577).

use super::*;
use crate::error::Code;

/// The rows and sequences a test reads back, the extremes among them.
const EXTREMES: [(RowId, u64); 7] = [(0, 0), (0, 1), (1, 0), (7, 300), (1 << 40, 0), (u64::MAX, 0), (u64::MAX, u64::MAX)];

/// Verifies: [DESIGN] RULES.md D1577. A number holds its row and sequence,
/// its key's bytes sort as the numbers do, which sort by row and then by
/// sequence, and a row's numbers lie from its first to its last.
#[test]
fn numbers_hold_their_row_and_sort_by_it() {
    for (row, sequence) in EXTREMES {
        let docno = numbered(row, sequence);
        assert_eq!((row_of(docno), sequence_of(docno)), (row, sequence));
        assert_eq!(docno_from(&docno_bytes(docno)).unwrap(), docno);
        assert!(first_of(row) <= docno && docno <= last_of(row));
    }
    for pair in EXTREMES.windows(2) {
        let (a, b) = (numbered(pair[0].0, pair[0].1), numbered(pair[1].0, pair[1].1));
        assert!(a < b && docno_bytes(a) < docno_bytes(b), "{pair:?}");
    }
    assert_eq!(docno_from(&[0; DOCNO_BYTES - 1]).unwrap_err().code, Code::Corrupt);
}

/// Verifies: [DESIGN] RULES.md D1577, a block's numbers. Each number after
/// another reads back, a difference of every row too, and takes the bytes
/// `after_len` says. A sequence of 0 takes nothing past its rows'
/// difference, and any other its own varint. Whole numbers read back.
/// Bytes cut short at any byte are refused.
///
/// MC/DC of `take_after`, whether a sequence follows: the same rows'
/// difference with the low bit clear and set are its pair.
#[test]
fn numbers_read_back_after_another_and_whole() {
    let mut before = 0;
    for (row, sequence) in EXTREMES {
        let docno = numbered(row, sequence);
        let mut out = Vec::new();
        put_after(&mut out, before, docno);
        assert_eq!(out.len(), after_len(before, docno), "{row} {sequence}");
        assert_eq!(take_after(&out, before).unwrap(), (docno, &[][..]));
        for cut in 0..out.len() {
            assert_eq!(take_after(&out[..cut], before).unwrap_err().code, Code::Corrupt);
        }
        let mut whole = Vec::new();
        put_whole(&mut whole, docno);
        assert_eq!(take_whole(&whole).unwrap(), (docno, &[][..]));
        before = docno;
    }
    let (plain, flagged) = (vec![4_u8], vec![5_u8, 3]);
    assert_eq!(take_after(&plain, first_of(10)).unwrap().0, numbered(12, 0), "no sequence follows");
    assert_eq!(take_after(&flagged, first_of(10)).unwrap().0, numbered(12, 3), "a sequence follows");
    let mut every = Vec::new();
    put_after(&mut every, 0, last_of(u64::MAX));
    assert_eq!(take_after(&every, 0).unwrap().0, last_of(u64::MAX), "a difference of every row");
    assert_eq!(take_after(&every, first_of(1)).unwrap_err().code, Code::Corrupt, "past the last row");
}

/// Verifies: [DESIGN] RULES.md D1577. The least sequence free is the first
/// a row's other documents do not hold, whatever order they are in, and
/// held twice counts once. The boundaries: none held, a gap at the first,
/// a gap in the middle, and none.
#[test]
fn the_least_free_sequence_is_the_first_not_held() {
    assert_eq!(least_free(&[]).unwrap(), 0);
    assert_eq!(least_free(&[1, 2]).unwrap(), 0, "a gap at the first");
    assert_eq!(least_free(&[3, 0, 1]).unwrap(), 2, "a gap in the middle");
    assert_eq!(least_free(&[2, 1, 0, 1]).unwrap(), 3, "none, one held twice");
}
