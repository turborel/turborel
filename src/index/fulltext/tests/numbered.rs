//! Unit tests of a full-text index's documents numbered by their rows. The
//! numbers are the same whatever order the documents came in, a row's
//! documents take the least sequences free, and a writer adding the rows
//! a fill beside it adds leaves what adding them all in turn leaves
//! (RULES.md D1577, D1568, R-TEST-1, R-TEST-2).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;

use super::keys::{Doc, DocumentValue, document_key};
use super::numbers::{first_of, row_of, sequence_of};
use super::*;
use crate::index::cut_check::alike;
use crate::index::{InTurn, Job, Pieces, PreparedLoad};
use crate::spill::testing::{Held, areas};

/// TEXT_MATCHES of the index's column.
fn common() -> Predicate {
    Predicate { function: crate::functions::ScalarRef(Arc::new(crate::fulltext::matches::TextMatches)), column: 0, argument: Some(0) }
}

/// Documents of rows, some of two versions, one null, one long.
fn documents() -> Vec<(Key, RowId)> {
    let mut out = Vec::new();
    for row in 0..240_u64 {
        let text = format!("term{} common the text{} common", row % 23, row % 7);
        out.push((doc(&text), row));
        if row % 5 == 0 {
            out.push((doc(&text), row));
        }
    }
    out.push((doc(&"long ".repeat(20_000)), 300));
    out.push((Key(vec![Value::Null]), 301));
    out
}

/// The number of `key`'s document in `row`, from its entry; none if it
/// has none or it cannot be read.
fn number(index: &FullTextIndex, key: &Key, row: RowId) -> Option<keys::DocNo> {
    let hash = document::hash_in(key, &index.reading).ok()??;
    let found = index.tree.get(&document_key(Doc { row, hash })).ok()?;
    found.and_then(|value| DocumentValue::decode(&value, row).ok()).map(|value| value.docno)
}

/// Verifies: [DESIGN] RULES.md D1577. A document is numbered by its row,
/// of sequence 0 while it is its row's only one. A row's other documents,
/// versions of it kept for older snapshots, take the least sequence its
/// documents leave free, so one taken back leaves its sequence to the
/// next. The boundaries: the first sequence, one past the last held, and
/// one freed below the last.
#[test]
fn a_rows_documents_take_the_least_sequence_free() {
    let index = index();
    let (a, b, c, d) = (doc("first text"), doc("second text"), doc("third text"), doc("fourth text"));
    for key in [&a, &b, &c] {
        index.insert(key.clone(), 5).unwrap();
    }
    index.insert(doc("another row"), 6).unwrap();
    let sequences = |keys: &[&Key]| keys.iter().map(|key| number(&index, key, 5).map(sequence_of)).collect::<Vec<_>>();
    assert_eq!(sequences(&[&a, &b, &c]), [Some(0), Some(1), Some(2)]);
    assert_eq!(number(&index, &a, 5).map(row_of), Some(5));
    assert_eq!(number(&index, &doc("another row"), 6), Some(first_of(6)), "another row's first document");
    index.remove(&b, 5).unwrap();
    index.insert(d.clone(), 5).unwrap();
    assert_eq!(sequences(&[&a, &b, &c, &d]), [Some(0), None, Some(2), Some(1)], "the freed sequence taken");
    index.insert(b.clone(), 5).unwrap();
    assert_eq!(sequences(&[&b]), [Some(3)], "one past the last held");
}

/// Verifies: [DESIGN] RULES.md D1577, Appendix D. The last row a number
/// holds is indexed, and a row past it is refused with SQLCODE -900,
/// leaving no entry.
#[test]
fn a_row_past_what_numbers_hold_is_refused() {
    let index = index();
    index.insert(doc("the last row"), numbers::MOST_ROW).unwrap();
    assert_eq!(number(&index, &doc("the last row"), numbers::MOST_ROW), Some(first_of(numbers::MOST_ROW)));
    let past = numbers::MOST_ROW.saturating_add(1);
    assert_eq!(index.insert(doc("past the last"), past).unwrap_err().code, Code::Unsupported);
    assert_eq!(number(&index, &doc("past the last"), past), None, "nothing written");
}

/// Verifies: [DESIGN] RULES.md D1577, D1508. Documents added in any order,
/// in row order, against it, or the versions of each row first, are
/// numbered alike, so their postings, statistics and entries are the same,
/// though their blocks split where each order's postings came.
#[test]
fn documents_added_in_any_order_are_numbered_alike() {
    let in_order = index();
    for (key, row) in documents() {
        in_order.insert(key, row).unwrap();
    }
    let against = index();
    for (key, row) in documents().into_iter().rev() {
        against.insert(key, row).unwrap();
    }
    assert_eq!(unfolded(&against), unfolded(&in_order));
    let mut by_parity = documents();
    by_parity.sort_by_key(|(_, row)| (row % 2, *row));
    let odd_first = index();
    for (key, row) in by_parity {
        odd_first.insert(key, row).unwrap();
    }
    assert_eq!(unfolded(&odd_first), unfolded(&in_order));
}

/// Pieces run on four threads beside a writer adding a version of each of
/// `rows` again, from the last row back, on a thread of its own begun
/// with the first pass.
struct Beside<'a> {
    load: &'a Arc<FullTextIndex>,
    rows: Vec<(Key, RowId)>,
    writer: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Pieces for Beside<'_> {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if writer.is_none() {
            let (index, rows) = (Arc::clone(self.load), self.rows.clone());
            *writer = Some(thread::spawn(move || {
                for (key, row) in rows.into_iter().rev() {
                    index.insert(key, row).unwrap();
                }
            }));
        }
        drop(writer);
        let (next, failed) = (AtomicUsize::new(0), Mutex::new(Ok(())));
        thread::scope(|scope| {
            for _ in 0..self.degree() {
                scope.spawn(|| taking(self.load, (&*job, count), (&next, &failed)));
            }
        });
        failed.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Runs the pieces of `job` below `count` that `next` gives this thread,
/// keeping a failure in `failed`.
fn taking(load: &FullTextIndex, (job, count): (&Job, usize), (next, failed): (&AtomicUsize, &Mutex<Result<()>>)) {
    loop {
        let n = next.fetch_add(1, Ordering::SeqCst);
        if n >= count {
            return;
        }
        if let Err(e) = PreparedLoad::piece(load, job, n) {
            *failed.lock().unwrap_or_else(PoisonError::into_inner) = Err(e);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1568, D1577. A writer adding versions of
/// the rows a fill beside it adds, on threads racing it, leaves each
/// document one posting of each of its terms counted once, numbered by
/// its row, its count the versions both added: the term counts, stems,
/// totals and postings that adding every version in turn leaves. The
/// fill's batches are small, so the writer meets many of them.
#[test]
fn a_writer_racing_a_fill_on_its_rows_leaves_what_adding_in_turn_does() {
    for round in 0..4 {
        let written: Vec<(Key, RowId)> = documents().into_iter().filter(|(_, row)| row % 3 != round % 3).collect();
        let serial = index();
        for (key, row) in documents().into_iter().chain(written.clone()) {
            serial.insert(key, row).unwrap();
        }
        let filled = index();
        let beside = Beside { load: &filled, rows: written, writer: Mutex::new(None) };
        filled.add_batches(&mut documents().into_iter().map(|entry| filled.prepare(entry)), &beside, 600).unwrap();
        beside.writer.lock().unwrap().take().unwrap().join().unwrap();
        assert_eq!(unfolded(&filled), unfolded(&serial), "round {round}");
        assert_eq!(filled.totals().unwrap(), serial.totals().unwrap(), "round {round}");
        let (serial, filled): (Arc<dyn Index>, Arc<dyn Index>) = (serial, Arc::<FullTextIndex>::clone(&filled));
        assert!(alike(&serial, &filled, &Probe::All, 8) > 1, "round {round}: every document in parts");
        let matches = Probe::Predicate { predicate: Box::new(common()), value: Value::Char("common".into()) };
        assert!(alike(&serial, &filled, &matches, 8) >= 1, "round {round}: a word's few blocks, of one leaf, in a part");
    }
}

/// Verifies: [DESIGN] RULES.md D1568, D1577. A fill whose batches hold a
/// row's several documents numbers them in their hashes' order, as the
/// whole load does, however its pieces are run.
#[test]
fn a_fill_numbers_a_rows_documents_in_their_hashes_order() {
    let mut entries = vec![(doc("zeta text"), 9), (doc("alpha text"), 9), (doc("mid text"), 9), (doc("other"), 10)];
    let hashed = |key: &Key| document::hash_in(key, &english()).unwrap().unwrap();
    let loaded = index();
    let work = areas(Some(Arc::new(Held { broken: false })), MEMORY_POOL_BYTES << 4_i32);
    loaded.load(&mut entries.clone().into_iter().map(Ok), (&work, Area::new(4_096, 64))).unwrap();
    for threads in [false, true] {
        let filled = index();
        entries.reverse();
        let ready = &mut entries.clone().into_iter().map(|entry| filled.prepare(entry));
        if threads {
            let rows = Vec::new();
            let beside = Beside { load: &filled, rows, writer: Mutex::new(None) };
            filled.add_batches(ready, &beside, 1 << 20).unwrap();
        } else {
            filled.add_batches(ready, &InTurn(&*filled), 1 << 20).unwrap();
        }
        assert_eq!(unfolded(&filled), unfolded(&loaded), "on threads {threads}");
    }
    let mut sorted: Vec<Key> = entries.iter().filter(|(_, row)| *row == 9).map(|(key, _)| key.clone()).collect();
    sorted.sort_by_key(|key| hashed(key));
    let sequences: Vec<u64> = sorted.iter().map(|key| sequence_of(number(&loaded, key, 9).unwrap())).collect();
    assert_eq!(sequences, [0, 1, 2]);
}
