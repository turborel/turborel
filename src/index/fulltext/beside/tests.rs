//! Unit tests of how a full-text fill beside writers cuts its batches,
//! groups its second records into runs and sends them to pieces.

use super::*;
use crate::index::fulltext::keys::{DocNo, block_key, statistic_key, stem_key};

/// A second posting record of `term` in document `docno`.
fn posting(term: &[u8], docno: DocNo) -> Vec<u8> {
    let mut record = block_key(term, docno);
    record.extend_from_slice(&1_u32.to_be_bytes());
    record.push(0);
    record
}

/// A second statistic record of `term` in document `docno`, `frequency`
/// times.
fn statistic(term: &[u8], docno: DocNo, frequency: u32) -> Vec<u8> {
    let mut record = statistic_key(term);
    record.extend_from_slice(&docno.to_be_bytes());
    record.extend_from_slice(&frequency.to_be_bytes());
    record
}

/// A second stem record of `term` under `stem` in document `docno`.
fn stem(stem: &[u8], term: &[u8], docno: DocNo) -> Vec<u8> {
    let mut record = stem_key(stem, term);
    record.extend_from_slice(&docno.to_be_bytes());
    record
}

/// The items of `cuts`, as plain values.
fn plain(cuts: Vec<Mutex<Vec<u32>>>) -> Vec<Vec<u32>> {
    cuts.into_iter().map(|items| items.into_inner().unwrap()).collect()
}

/// Verifies: [DESIGN] RULES.md D1568. A batch is cut into as many runs as
/// asked, as even as they come, none empty, together every item once in
/// order.
#[test]
fn a_batch_is_cut_into_even_runs_none_empty() {
    let items: Vec<u32> = (0..10).collect();
    let alone = |n: &u32| *n;
    assert_eq!(plain(cut(items.clone(), 4, alone)), vec![vec![0, 1, 2], vec![3, 4, 5], vec![6, 7, 8], vec![9]]);
    assert_eq!(plain(cut(vec![7_u32, 8, 9], 8, alone)), vec![vec![7], vec![8], vec![9]], "no more runs than items");
    assert_eq!(plain(cut(items.clone(), 0, alone)), vec![items], "one run at least");
    assert_eq!(plain(cut(Vec::new(), 4, alone)), Vec::<Vec<u32>>::new(), "no items, no run");
}

/// Verifies: [DESIGN] RULES.md D1568, D1577. A run ends at a row's end, so
/// a row's documents are numbered in one piece, in their hashes' order.
/// The boundary: a run's last item and the next of one row are kept
/// together, and of two rows are not.
#[test]
fn a_batch_is_cut_at_rows_ends() {
    let items: Vec<u32> = (0..10).collect();
    let pairs = plain(cut(items, 4, |n: &u32| n / 2));
    assert_eq!(pairs, vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7], vec![8, 9]]);
    let one_row = plain(cut(vec![5_u32; 6], 3, |_: &u32| 0_u64));
    assert_eq!(one_row, vec![vec![5; 6]], "one row is one run, however many pieces");
}

/// Verifies: [DESIGN] RULES.md D1568. Records are of one run if both are
/// of one term's postings, or of one entry's statistics or stem counts,
/// and no other record is of any.
///
/// MC/DC of `same_run`, whether the first has a run and the second's is
/// the same. A hashed record after a posting and two postings of one term
/// are the pair of the first condition. Two postings of one term and two
/// postings of two terms are the pair of the second.
#[test]
fn records_are_of_one_run_by_their_term_or_entry() {
    let (a1, a2, b1) = (posting(b"alpha", 1), posting(b"alpha", 9), posting(b"beta", 2));
    let hashed = vec![HASHED, 1, 2, 3];
    assert!(!same_run(&hashed, &a1), "a hashed record is of no run");
    assert!(same_run(&a1, &a2), "one term's postings");
    assert!(!same_run(&a1, &b1), "two terms' postings");
    assert!(same_run(&statistic(b"alpha", 1, 3), &statistic(b"alpha", 7, 1)), "one term's statistics");
    assert!(!same_run(&statistic(b"alpha", 1, 3), &statistic(b"beta", 1, 3)), "two terms' statistics");
    assert!(same_run(&stem(b"run", b"running", 1), &stem(b"run", b"running", 4)), "one stem entry's counts");
    assert!(!same_run(&stem(b"run", b"running", 1), &stem(b"run", b"runs", 1)), "two stem entries' counts");
    assert!(!same_run(&a1, &statistic(b"alpha", 1, 3)), "a posting and a statistic");
    assert_eq!(group_of(&[]), None, "an empty record is of no run");
}

/// Verifies: [DESIGN] RULES.md D1568. A run ends at the first record not
/// of it, and a record of no run is a run alone.
#[test]
fn a_run_ends_at_the_first_record_not_of_it() {
    let records = vec![posting(b"a", 1), posting(b"a", 2), posting(b"a", 3), posting(b"b", 1), vec![HASHED, 0]];
    assert_eq!(run_end(&records, 0), 3);
    assert_eq!(run_end(&records, 1), 3);
    assert_eq!(run_end(&records, 3), 4);
    assert_eq!(run_end(&records, 4), 5);
}

/// Verifies: [DESIGN] RULES.md D1568. Every record of a run goes to one
/// piece of the second pass, whatever its number, so no term's postings
/// of a batch are put by two threads, and each piece is one of those
/// asked.
#[test]
fn a_runs_records_go_to_one_piece() {
    for writes in [1_usize, 4, 16] {
        let first = piece_of(&posting(b"common", 1), writes);
        for docno in 2..200 {
            assert_eq!(piece_of(&posting(b"common", docno), writes), first, "{writes} pieces, document {docno}");
        }
        assert_eq!(piece_of(&statistic(b"common", 7, 2), writes), piece_of(&statistic(b"common", 9, 1), writes));
        let spread: std::collections::BTreeSet<usize> =
            (0_u32..400).map(|t| piece_of(&posting(format!("t{t}").as_bytes(), 1), writes)).collect();
        assert!(spread.iter().all(|piece| *piece < writes), "{writes} pieces: {spread:?}");
        assert_eq!(spread.len(), writes, "{writes} pieces: terms reach every piece");
        for t in 0_u32..400 {
            let term = format!("t{t}");
            let piece = piece_of(&posting(term.as_bytes(), 1), writes);
            assert_eq!(piece, term_stripe(term.as_bytes()).checked_rem(writes).unwrap(), "{term}: a posting goes by its stripe");
        }
    }
    assert_eq!(piece_of(&[HASHED, 1], 0), 0, "no pieces asked is one");
}

/// Verifies: [DESIGN] RULES.md D1568. A piece's records are sorted by
/// their runs alone, each run's records kept in the order they came, so a
/// term's postings read out of the order of their numbers are put in the
/// order they were read, and each run's records sit together.
#[test]
fn a_pieces_records_keep_each_runs_order_as_read() {
    let mut records = vec![
        posting(b"beta", 5),
        [HASHED, 9].to_vec(),
        posting(b"alpha", 7),
        posting(b"beta", 2),
        posting(b"alpha", 3),
        posting(b"beta", 4),
    ];
    in_runs(&mut records);
    let expected = vec![
        [HASHED, 9].to_vec(),
        posting(b"alpha", 7),
        posting(b"alpha", 3),
        posting(b"beta", 5),
        posting(b"beta", 2),
        posting(b"beta", 4),
    ];
    assert_eq!(records, expected);
}
