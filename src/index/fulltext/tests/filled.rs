//! Unit tests of a full-text index filled beside writers from its sorted
//! first records, its pieces run in turn and on many threads, beside a
//! writer's document and a writer's remove (RULES.md D1568, R-TEST-1).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use super::keys::{Doc, DocumentValue, document_key};
use super::*;
use crate::index::{Job, Pieces};
use crate::spill::sorted_records;
use crate::spill::testing::{Held, areas};

/// Documents of rows, some of two versions, one null, one long.
fn documents() -> Vec<(Key, RowId)> {
    let mut out = Vec::new();
    for row in 0..300_u64 {
        let text = format!("word{} shared the text{} shared", row % 29, row % 13);
        out.push((doc(&text), row));
        if row % 9 == 0 {
            out.push((doc(&text), row));
        }
    }
    out.push((doc(&"many ".repeat(20_000)), 400));
    out.push((Key(vec![Value::Null]), 401));
    out
}

/// An index of `documents` inserted one by one in row order.
fn inserted() -> Arc<FullTextIndex> {
    let index = index();
    let mut ordered = documents();
    ordered.sort_by_key(|(_, row)| *row);
    for (key, row) in ordered {
        index.insert(key, row).unwrap();
    }
    index
}

/// The work areas of a test's fill.
fn work() -> Arc<WorkAreas> {
    areas(Some(Arc::new(Held { broken: false })), MEMORY_POOL_BYTES << 4_i32)
}

/// A small area, so either pass takes many batches.
const SMALL: Area = Area { bytes: 4_096, batch: 64 };

/// The first records of `entries` made by `index`, sorted.
fn first_sorted(index: &FullTextIndex, entries: &[(Key, RowId)], work: &WorkAreas) -> crate::spill::Records {
    let mut records = Vec::new();
    for (key, row) in entries {
        SortedLoad::records(index, (key, *row), (work, SMALL), &mut records).unwrap();
    }
    sorted_records(work, SMALL, &mut records.into_iter().map(Ok)).unwrap()
}

/// Pieces run on `threads` threads at once, each taking the next not
/// taken, as a fill's workers take them.
struct Threads<'a> {
    load: &'a FullTextIndex,
    threads: usize,
}

impl Pieces for Threads<'_> {
    fn degree(&self) -> usize {
        self.threads
    }
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        let (next, failed) = (AtomicUsize::new(0), Mutex::new(Ok(())));
        thread::scope(|scope| {
            for _ in 0..self.threads {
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
        if let Err(e) = SortedLoad::piece(load, job, n) {
            *failed.lock().unwrap_or_else(PoisonError::into_inner) = Err(e);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1568, D1521. An index filled beside
/// writers from its sorted first records, in many batches, holds exactly
/// the tree of the same entries inserted one by one in row order, its
/// pieces run in turn or on four threads at once.
#[test]
fn a_fill_beside_writers_equals_inserting_one_by_one() {
    let expected = dump(&inserted());
    let work = work();
    let alone = index();
    let mut entries = documents().into_iter().rev().map(Ok);
    alone.load_beside_writers(&mut entries, (&work, SMALL)).unwrap();
    assert_eq!(dump(&alone), expected, "in turn");
    let many = index();
    let sorted = first_sorted(&many, &documents(), &work);
    SortedLoad::load_pieces(&*many, sorted, LoadKind::BesideWriters, (&work, SMALL), &Threads { load: &many, threads: 4 }).unwrap();
    assert_eq!(dump(&many), expected, "on four threads");
    assert_eq!(many.totals().unwrap().documents, 301);
}

/// Verifies: [DESIGN] RULES.md D1568, D29. A document a writer added before
/// the fill reached it has the fill's versions added to its count, is not
/// numbered or posted again, and the index answers its words once.
#[test]
fn a_fill_beside_writers_adds_to_a_writers_document() {
    let index = index();
    let (key, row) = (doc("word3 shared the text3 shared"), 3);
    index.insert(key.clone(), row).unwrap();
    let work = work();
    let mut entries = documents().into_iter().map(Ok);
    index.load_beside_writers(&mut entries, (&work, SMALL)).unwrap();
    let hash = document::hash_in(&key, &english()).unwrap().unwrap();
    let value = index.tree.get(&document_key(Doc { row, hash })).unwrap().unwrap();
    let found = DocumentValue::decode(&value).unwrap();
    assert_eq!((found.count, found.docno), (2, 0), "counted twice, numbered by the writer");
    assert_eq!(index.totals().unwrap(), inserted().totals().unwrap());
    assert_eq!(index.rows_of(&key).unwrap(), vec![row], "its rows once");
}

/// Pieces run in turn, a writer's remove of one document begun on a
/// thread of its own once the first batch is counted, so before its terms
/// are written.
struct Meddled<'a> {
    load: &'a Arc<FullTextIndex>,
    remove: (Key, RowId),
    writer: Mutex<Option<thread::JoinHandle<Result<()>>>>,
    /// Whether the remove had ended while the fill went on.
    early: Mutex<Option<bool>>,
}

impl Pieces for Meddled<'_> {
    fn degree(&self) -> usize {
        1
    }
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        (0..count).try_for_each(|n| SortedLoad::piece(&**self.load, &*job, n))?;
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if writer.is_none() {
            let (index, (key, row)) = (Arc::clone(self.load), self.remove.clone());
            let handle = thread::spawn(move || index.remove(&key, row));
            thread::sleep(Duration::from_millis(200));
            *self.early.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle.is_finished());
            *writer = Some(handle);
        }
        Ok(())
    }
}

/// Verifies: [DESIGN] RULES.md D1568. A writer's remove of the last count
/// of a document the fill counted but has not yet written the terms of
/// waits for the fill to end, and then takes back every entry of it, so
/// no term of it is left.
#[test]
fn a_writers_remove_waits_for_a_fill_beside_writers() {
    let index = index();
    let lone = (doc("solitary"), 7);
    let mut entries = vec![lone.clone(), (doc("other words"), 8)];
    entries.extend(documents().into_iter().filter(|(_, row)| *row > 8));
    let work = work();
    let sorted = first_sorted(&index, &entries, &work);
    let meddled = Meddled { load: &index, remove: lone.clone(), writer: Mutex::new(None), early: Mutex::new(None) };
    SortedLoad::load_pieces(&*index, sorted, LoadKind::BesideWriters, (&work, SMALL), &meddled).unwrap();
    assert_eq!(*meddled.early.lock().unwrap(), Some(false), "the remove waited");
    let writer = meddled.writer.lock().unwrap().take().unwrap();
    writer.join().unwrap().unwrap();
    assert!(index.rows_of(&doc("solitary")).unwrap().is_empty(), "no posting left");
    let term = |(key, _): &(Vec<u8>, Vec<u8>)| key.windows(8).any(|w| w == b"solitary");
    assert_eq!(dump(&index).iter().filter(|entry| term(entry)).count(), 0, "no statistic or stem left");
}
