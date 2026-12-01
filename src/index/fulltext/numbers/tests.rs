//! Unit tests of document numbers by row. They sort as their rows do, read
//! back as written in a key and after another in a block, at the extremes
//! of rows and sequences, refuse bytes cut short, and refuse a row past
//! what they number (RULES.md D1577).

use super::*;

/// The rows and sequences a test reads back, the extremes among them.
const EXTREMES: [(RowId, u64); 7] = [(0, 0), (0, 1), (1, 0), (7, 300), (1 << 40, 0), (MOST_ROW, 0), (MOST_ROW, MOST_SEQUENCE - 1)];

/// Verifies: [DESIGN] RULES.md D1577. A number holds its row and sequence,
/// is the row's id shifted past the sequence's 16 bits, its key's bytes
/// sort as the numbers do, which sort by row and then by sequence, and a
/// row's numbers lie from its first to its last.
#[test]
fn numbers_hold_their_row_and_sort_by_it() {
    for (row, sequence) in EXTREMES {
        let docno = numbered(row, sequence).unwrap();
        assert_eq!(docno, (row << 16_u32) | sequence);
        assert_eq!((row_of(docno), sequence_of(docno)), (row, sequence));
        assert_eq!(docno_from(&docno_bytes(docno)).unwrap(), docno);
        assert!(first_of(row) <= docno && docno <= last_of(row));
    }
    for pair in EXTREMES.windows(2) {
        let (a, b) = (numbered(pair[0].0, pair[0].1).unwrap(), numbered(pair[1].0, pair[1].1).unwrap());
        assert!(a < b && docno_bytes(a) < docno_bytes(b), "{pair:?}");
    }
    assert_eq!(docno_from(&[0; DOCNO_BYTES - 1]).unwrap_err().code, Code::Corrupt);
    assert_eq!(
        (first_of(MOST_ROW.saturating_add(1)), last_of(MOST_ROW.saturating_add(1))),
        (DocNo::MAX, DocNo::MAX),
        "a row past the last"
    );
}

/// Verifies: [DESIGN] RULES.md D1577, Appendix D. A row of an id past
/// 2^48 less 1, a sequence past 65,535, or the last row's last sequence,
/// the number that ends a search's streams, is refused with SQLCODE -900.
///
/// MC/DC of `numbered`'s refusal: the last row and the one past it are the
/// row's pair, the last sequence and the one past it the sequence's, and
/// the last sequence of the last row and of the one before it the last
/// number's.
#[test]
fn a_row_past_what_the_index_numbers_is_refused() {
    assert_eq!(MOST_ROW, (1_u64 << 48_u32) - 1);
    assert!(numbered(MOST_ROW, 0).is_ok());
    assert_eq!(numbered(MOST_ROW.saturating_add(1), 0).unwrap_err().code, Code::Unsupported, "a row past the last");
    assert_eq!(numbered(RowId::MAX, 0).unwrap_err().code, Code::Unsupported);
    assert!(numbered(3, MOST_SEQUENCE).is_ok());
    assert_eq!(numbered(3, MOST_SEQUENCE.saturating_add(1)).unwrap_err().code, Code::Unsupported, "a sequence past the last");
    assert_eq!(numbered(MOST_ROW, MOST_SEQUENCE).unwrap_err().code, Code::Unsupported, "the last number of all");
    assert_eq!(numbered(MOST_ROW.saturating_sub(1), MOST_SEQUENCE).unwrap(), last_of(MOST_ROW.saturating_sub(1)));
}

/// Verifies: [DESIGN] RULES.md D1577, a block's numbers. Each number after
/// another reads back, a difference of every row too, and takes the bytes
/// `after_len` says. A sequence of 0 takes nothing past its rows'
/// difference, and any other its own varint. Bytes cut short at any byte
/// are refused, and so is a row or a sequence past the last.
///
/// MC/DC of `take_after`, whether a sequence follows: the same rows'
/// difference with the low bit clear and set are its pair.
#[test]
fn numbers_read_back_after_another() {
    let mut before = 0;
    for (row, sequence) in EXTREMES {
        let docno = numbered(row, sequence).unwrap();
        let mut out = Vec::new();
        put_after(&mut out, before, docno);
        assert_eq!(out.len(), after_len(before, docno), "{row} {sequence}");
        assert_eq!(take_after(&out, before).unwrap(), (docno, &[][..]));
        for cut in 0..out.len() {
            assert_eq!(take_after(&out[..cut], before).unwrap_err().code, Code::Corrupt);
        }
        before = docno;
    }
    let (plain, flagged) = (vec![4_u8], vec![5_u8, 3]);
    assert_eq!(take_after(&plain, first_of(10)).unwrap().0, numbered(12, 0).unwrap(), "no sequence follows");
    assert_eq!(take_after(&flagged, first_of(10)).unwrap().0, numbered(12, 3).unwrap(), "a sequence follows");
    let mut every = Vec::new();
    let most = numbered(MOST_ROW, MOST_SEQUENCE.saturating_sub(1)).unwrap();
    put_after(&mut every, 0, most);
    assert_eq!(every.len(), 10, "seven bytes of rows, three of the sequence");
    assert_eq!(take_after(&every, 0).unwrap().0, most, "a difference of every row");
    assert_eq!(take_after(&every, first_of(1)).unwrap_err().code, Code::Corrupt, "past the last row");
    let mut long = Vec::new();
    put_varint(&mut long, 1);
    put_varint(&mut long, MOST_SEQUENCE.saturating_add(1));
    assert_eq!(take_after(&long, 0).unwrap_err().code, Code::Corrupt, "past the last sequence");
}

/// Verifies: [DESIGN] RULES.md D1577. The least sequence free is the first
/// a row's other documents do not hold, whatever order they are in, and
/// held twice counts once. The boundaries: none held, a gap at the first,
/// a gap in the middle, and none.
#[test]
fn the_least_free_sequence_is_the_first_not_held() {
    assert_eq!(least_free(&[]), 0);
    assert_eq!(least_free(&[1, 2]), 0, "a gap at the first");
    assert_eq!(least_free(&[3, 0, 1]), 2, "a gap in the middle");
    assert_eq!(least_free(&[2, 1, 0, 1]), 3, "none, one held twice");
    assert_eq!(least_free(&[0, 1, 2, 3, 4, 5]), 6, "every one held");
}
