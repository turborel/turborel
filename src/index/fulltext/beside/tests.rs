//! Unit tests of how a full-text fill beside writers cuts its batches and
//! groups its second records into runs.

use super::*;
use crate::index::fulltext::keys::{block_key, statistic_key, stem_key};

/// A second posting record of `term` in document `docno`.
fn posting(term: &[u8], docno: u64) -> Vec<u8> {
    let mut record = block_key(term, docno);
    record.extend_from_slice(&1_u32.to_be_bytes());
    record.push(0);
    record
}

/// A second statistic record of `term` in document `docno`, `frequency`
/// times.
fn statistic(term: &[u8], docno: u64, frequency: u32) -> Vec<u8> {
    let mut record = statistic_key(term);
    record.extend_from_slice(&docno.to_be_bytes());
    record.extend_from_slice(&frequency.to_be_bytes());
    record
}

/// A second stem record of `term` under `stem` in document `docno`.
fn stem(stem: &[u8], term: &[u8], docno: u64) -> Vec<u8> {
    let mut record = stem_key(stem, term);
    record.extend_from_slice(&docno.to_be_bytes());
    record
}

/// Verifies: [DESIGN] RULES.md D1568. A batch is cut into as many ranges
/// as asked, as even as they come, none empty, together every item once.
#[test]
fn a_batch_is_cut_into_even_ranges_none_empty() {
    assert_eq!(even_cuts(10, 4), vec![0..3, 3..6, 6..9, 9..10]);
    assert_eq!(even_cuts(3, 8), vec![0..1, 1..2, 2..3], "no more ranges than items");
    assert_eq!(even_cuts(5, 0), vec![0..5], "one range at least");
    assert_eq!(even_cuts(0, 4), Vec::<Range<usize>>::new(), "no items, no range");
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

/// Verifies: [DESIGN] RULES.md D1568. A batch of second records is cut
/// between runs alone, so no term's postings are put by two pieces, and
/// its cuts together hold every record once, in order.
#[test]
fn a_batch_of_second_records_is_never_cut_within_a_terms_postings() {
    let mut records: Vec<Vec<u8>> = (1..=7).map(|n| posting(b"common", n)).collect();
    records.push(posting(b"rare", 3));
    records.extend((1..=4).map(|n| statistic(b"common", n, 1)));
    for pieces in 1..=12 {
        let cuts = term_cuts(&records, pieces);
        let mut next = 0_usize;
        for cut in &cuts {
            assert_eq!(cut.start, next, "{pieces} pieces: contiguous");
            assert!(cut.end > cut.start, "{pieces} pieces: none empty");
            let (Some(before), Some(after)) = (cut.end.checked_sub(1).and_then(|at| records.get(at)), records.get(cut.end)) else {
                next = cut.end;
                continue;
            };
            assert!(!same_run(before, after), "{pieces} pieces: cut within a run at {}", cut.end);
            next = cut.end;
        }
        assert_eq!(next, records.len(), "{pieces} pieces: every record");
    }
    assert_eq!(term_cuts(&records, 1), vec![0..records.len()]);
    assert_eq!(term_cuts(&[], 4), Vec::<Range<usize>>::new());
}
