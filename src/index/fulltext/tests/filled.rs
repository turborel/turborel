//! Unit tests of a full-text index's adds beside writers written in
//! pieces, run in turn and on many threads, beside a writer's document and
//! a writer's remove (RULES.md D1568, R-TEST-1).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Mutex, PoisonError, TryLockError};
use std::thread;
use std::time::Duration;

use super::keys::{Doc, DocumentValue, document_key};
use super::*;
use crate::index::{InTurn, Job, LoadKind, Pieces, PreparedLoad, SortedLoad};

/// Documents of rows, some of two versions alike, some of two versions
/// of other documents, one null, one long.
fn documents() -> Vec<(Key, RowId)> {
    let mut out = Vec::new();
    for row in 0..300_u64 {
        let text = format!("word{} shared the text{} shared", row % 29, row % 13);
        out.push((doc(&text), row));
        if row % 9 == 0 {
            out.push((doc(&text), row));
        }
        if row % 7 == 3 {
            out.push((doc(&format!("another word{} of the row", row % 31)), row));
        }
    }
    out.push((doc(&"many ".repeat(20_000)), 400));
    out.push((Key(vec![Value::Null]), 401));
    out
}

/// An index of `documents` inserted one by one in row order, a row's in
/// their hashes' order.
fn inserted() -> Arc<FullTextIndex> {
    let index = index();
    in_turn(&index, documents());
    index
}

/// Inserts each of `entries` into `index` one by one, by row and then by
/// hash, the order a fill numbers a row's documents in.
fn in_turn(index: &FullTextIndex, mut entries: Vec<(Key, RowId)>) {
    entries.sort_by_key(|(key, row)| (*row, document::hash_in(key, &english()).unwrap()));
    for (key, row) in entries {
        index.insert(key, row).unwrap();
    }
}

/// The bytes of text of a test's batch, so its documents take many.
const BATCH: usize = 2_000;

/// Each of `entries` made ready by `index`, in turn.
fn made_ready(index: &FullTextIndex, entries: Vec<(Key, RowId)>) -> impl Iterator<Item = Result<crate::index::Prepared>> + '_ {
    entries.into_iter().map(|entry| index.prepare(entry))
}

/// Pieces run on `width` threads at once, each taking the next not
/// taken, as a fill's workers take them.
struct Threads<'a> {
    load: &'a FullTextIndex,
    width: usize,
    via: Via,
}

/// How a test runs a piece, of a split add's job or a sorted load's.
type Via = fn(&FullTextIndex, &Job, usize) -> Result<()>;

/// A piece of a split add's job.
fn prepared(load: &FullTextIndex, job: &Job, n: usize) -> Result<()> {
    PreparedLoad::piece(load, job, n)
}

/// A piece of a sorted load's job.
fn sorted(load: &FullTextIndex, job: &Job, n: usize) -> Result<()> {
    SortedLoad::piece(load, job, n)
}

impl Pieces for Threads<'_> {
    fn degree(&self) -> usize {
        self.width
    }
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        let (next, failed) = (AtomicUsize::new(0), Mutex::new(Ok(())));
        thread::scope(|scope| {
            for _ in 0..self.width {
                scope.spawn(|| taking((self.load, self.via), (&*job, count), (&next, &failed)));
            }
        });
        failed.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Runs the pieces of `job` below `count` that `next` gives this thread,
/// keeping a failure in `failed`.
fn taking((load, via): (&FullTextIndex, Via), (job, count): (&Job, usize), (next, failed): (&AtomicUsize, &Mutex<Result<()>>)) {
    loop {
        let n = next.fetch_add(1, Ordering::SeqCst);
        if n >= count {
            return;
        }
        if let Err(e) = via(load, job, n) {
            *failed.lock().unwrap_or_else(PoisonError::into_inner) = Err(e);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1568, D1528. Adds beside writers written
/// in pieces, many batches of them, hold exactly the tree of the same
/// entries inserted one by one in their order, the pieces run in turn or
/// on four threads at once.
#[test]
fn adds_beside_writers_in_pieces_equal_inserting_one_by_one() {
    let expected = dump(&inserted());
    let whole = index();
    whole.add_all(&mut made_ready(&whole, documents()), (&InTurn(&*whole), whole.spill.area)).unwrap();
    assert_eq!(dump(&whole), expected, "one batch in turn");
    let alone = index();
    alone.add_batches(&mut made_ready(&alone, documents()), &InTurn(&*alone), BATCH).unwrap();
    assert_eq!(dump(&alone), expected, "batches in turn");
    let many = index();
    many.add_batches(&mut made_ready(&many, documents()), &Threads { load: &many, width: 4, via: prepared }, BATCH).unwrap();
    assert_eq!(dump(&many), expected, "batches on four threads");
    assert_eq!(many.totals().unwrap().documents, 344);
}

/// Verifies: [DESIGN] RULES.md D1568, D29. A document a writer added before
/// the fill reached it has the fill's versions added to its count, is not
/// numbered or posted again, and the index answers it once. One whose
/// versions fall in two batches is counted once for each, and numbered
/// once, by its row.
#[test]
fn adds_beside_writers_add_to_a_document_there() {
    let index = index();
    let (key, row) = (doc("word3 shared the text3 shared"), 3);
    index.insert(key.clone(), row).unwrap();
    let mut entries = documents();
    entries.push((key.clone(), row));
    index.add_batches(&mut made_ready(&index, entries), &InTurn(&*index), BATCH).unwrap();
    let hash = document::hash_in(&key, &english()).unwrap().unwrap();
    let value = index.tree.get(&document_key(Doc { row, hash })).unwrap().unwrap();
    let found = DocumentValue::decode(&value, row).unwrap();
    assert_eq!((found.count, found.docno), (3, numbers::first_of(row)), "counted three times, numbered by its row");
    assert_eq!(index.totals().unwrap(), inserted().totals().unwrap());
    assert_eq!(index.rows_of(&key).unwrap(), vec![row], "its rows once");
}

/// How long a piece gives a writer's remove to end while the fill holds
/// its lock. The remove cannot end then, as it takes that lock, so the
/// bound never decides a pass. It only lets a remove that skips the lock
/// end before the fill writes its terms, so the test catches it.
const REMOVE_WAIT: Duration = Duration::from_millis(200);

/// How long the test waits for the remove once the fill has ended, which
/// only turns a hang into a failure (R-TEST-5).
const REMOVE_END: Duration = Duration::from_secs(60);

/// Pieces run in turn, a writer's remove of one document begun on a
/// thread of its own once the first batch is counted, so before its terms
/// are written. The remove's result comes back on a channel.
struct Meddled<'a> {
    load: &'a Arc<FullTextIndex>,
    remove: (Key, RowId),
    ended: Mutex<Option<Receiver<Result<()>>>>,
    /// Whether the fill held its lock against removes as the remove began,
    /// and whether the remove had ended while the fill went on.
    early: Mutex<Option<(bool, bool)>>,
}

impl Pieces for Meddled<'_> {
    fn degree(&self) -> usize {
        1
    }
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        (0..count).try_for_each(|n| PreparedLoad::piece(&**self.load, &*job, n))?;
        let mut ended = self.ended.lock().unwrap_or_else(PoisonError::into_inner);
        if ended.is_none() {
            let (index, (key, row)) = (Arc::clone(self.load), self.remove.clone());
            let (tell, told) = channel();
            // The receiver is gone only once the test has failed.
            thread::spawn(move || drop(tell.send(index.remove(&key, row))));
            let held = matches!(self.load.building.try_read(), Err(TryLockError::WouldBlock));
            let early = !matches!(told.recv_timeout(REMOVE_WAIT), Err(RecvTimeoutError::Timeout));
            *self.early.lock().unwrap_or_else(PoisonError::into_inner) = Some((held, early));
            *ended = Some(told);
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
    let meddled = Meddled { load: &index, remove: lone.clone(), ended: Mutex::new(None), early: Mutex::new(None) };
    index.add_batches(&mut made_ready(&index, entries), &meddled, BATCH).unwrap();
    assert_eq!(*meddled.early.lock().unwrap(), Some((true, false)), "the fill held its lock, and the remove waited");
    let ended = meddled.ended.lock().unwrap().take().unwrap();
    ended.recv_timeout(REMOVE_END).unwrap().unwrap();
    assert!(index.rows_of(&doc("solitary")).unwrap().is_empty(), "no posting left");
    let term = |(key, _): &(Vec<u8>, Vec<u8>)| key.windows(8).any(|w| w == b"solitary");
    assert_eq!(dump(&index).iter().filter(|entry| term(entry)).count(), 0, "no statistic or stem left");
}

/// Pieces run in turn, a writer's add of a document of a row of the
/// first batch made once that batch is looked at, so before it is counted.
struct Interloped<'a> {
    load: &'a FullTextIndex,
    add: Mutex<Option<(Key, RowId)>>,
}

impl Pieces for Interloped<'_> {
    fn degree(&self) -> usize {
        1
    }
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        (0..count).try_for_each(|n| PreparedLoad::piece(self.load, &*job, n))?;
        if let Some((key, row)) = self.add.lock().unwrap_or_else(PoisonError::into_inner).take() {
            self.load.insert(key, row)?;
        }
        Ok(())
    }
}

/// Verifies: [DESIGN] RULES.md D1568, D1577. A writer's document of a row
/// the fill has looked at but not yet counted takes the row's free
/// sequence first, and the fill's document of the row the next, so the
/// tree is the one of the writer's added first and the rest one by one.
#[test]
fn a_writers_document_of_a_row_looked_at_is_numbered_before_the_fills() {
    let writers = (doc("interloper words"), 5);
    let expected = index();
    expected.insert(writers.0.clone(), writers.1).unwrap();
    in_turn(&expected, documents());
    let index = index();
    let interloped = Interloped { load: &index, add: Mutex::new(Some(writers.clone())) };
    index.add_batches(&mut made_ready(&index, documents()), &interloped, BATCH).unwrap();
    let fills = doc("word5 shared the text5 shared");
    let docno = |key: &Key| {
        let hash = document::hash_in(key, &english()).unwrap().unwrap();
        DocumentValue::decode(&index.tree.get(&document_key(Doc { row: 5, hash })).unwrap().unwrap(), 5).unwrap().docno
    };
    assert_eq!((docno(&writers.0), docno(&fills)), (numbers::first_of(5), numbers::first_of(5) + 1), "the writer's first");
    assert_eq!(dump(&index), dump(&expected));
    assert_eq!(index.totals().unwrap().documents, 345);
}

/// The first records of `documents` made by `index`, sorted by document,
/// as a whole load's first sort gives them.
fn by_document(index: &FullTextIndex) -> crate::spill::Records {
    let (areas, mut out) = (index.spill.areas(), Vec::new());
    for (key, row) in documents() {
        index.records((&key, row), (&areas, index.spill.area), &mut out).unwrap();
    }
    out.sort();
    Box::new(out.into_iter().map(Ok))
}

/// Verifies: [DESIGN] RULES.md D1568, D1521. A whole load on four threads,
/// its second sort and its tree's load cut into ranges of their keys, its
/// work area so small that each range's records spill many times, holds
/// exactly the tree one load on one thread makes.
#[test]
fn a_whole_load_cut_into_ranges_equals_one_load() {
    let one = index();
    one.load_sorted(by_document(&one), LoadKind::Whole, (&one.spill.areas(), one.spill.area)).unwrap();
    let ranged = index();
    let pieces = Threads { load: &ranged, width: 4, via: sorted };
    ranged.load_sorted_on(by_document(&ranged), LoadKind::Whole, (&ranged.spill.areas(), ranged.spill.area), &pieces).unwrap();
    assert_eq!(dump(&ranged), dump(&one));
    assert_eq!(ranged.totals().unwrap(), one.totals().unwrap());
    assert_eq!(ranged.rows_of(&doc("word3 shared the text3 shared")).unwrap(), one.rows_of(&doc("word3 shared the text3 shared")).unwrap());
}
