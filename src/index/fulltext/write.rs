//! \[DESIGN\] A full-text index's entries written and taken back (RULES.md
//! D86, D29). Each (document hash, row) pair is counted, one for each
//! version holding it. The insert that makes the count one writes the
//! document's postings and adds it to its terms' statistics, their stems'
//! counts and the totals. The remove that takes the last count reads the
//! document again and takes all of that back. Either reads the document
//! as it streams, its places sorted in a work area (`postings.rs`, D38).
//! It reads it before it takes the row's lock, and of an index whose
//! language a plug-in serves it reads each term's stem then too. So no
//! plug-in is called under the lock (RULES.md R-ERR-4). A failed insert's
//! undo reads no document. It takes back the terms the insert kept as it
//! counted them, with their stems, in a list that spills to the work area.
//! A count a write retired is left out of the statistics until it is
//! taken (`retired.rs`, RULES.md D3082).
//!
//! A document is numbered by its row when first counted, under the row's
//! stripe lock, the least sequence the row's other documents leave free
//! (`numbers.rs`, RULES.md D1577). Its postings go in each term's blocks
//! under that number (`block.rs`), so they are in row order.
//!
//! A row's count and what is written or taken back with it change under
//! the row's stripe lock (`FullTextIndex::row_lock`), so an insert never
//! meets a remove of the same row half done. Garbage collection removes
//! an old version's entry holding no row lock of the table's. A term's
//! blocks are rewritten under its stripe lock (`FullTextIndex::term_lock`),
//! taken after the row's and one at a time, so locks are taken in one
//! order and never wait in a cycle. Each count of a term, a stem or the
//! totals is changed in one descent, under its leaf's lock
//! (`BLinkTree::update`), so threads inserting documents of other rows at
//! once never lose one. A document's writes failing part way are taken
//! back, as far as storage lets them be, before the error is given,
//! because a failed change has not been made (`Index`). A remove waits for
//! a fill beside writers to end (`beside.rs`, RULES.md D1568).

use std::cell::Cell;

use super::FullTextIndex;
use super::block::{Places, Posting};
use super::document::{hash_of, single};
use super::keys::{
    COUNTS_KEY, Counts, Doc, DocNo, DocumentValue, TermStatistics, corrupt, count_of, count_value, document_key, hashed_key, number_key,
    number_value, overflow_key, put_varint, statistic_key, stem_key, take_varint,
};
use super::numbers::Found;
use super::postings::{Event, Read, Runs, read, stemmed};
use super::retired::Retired;
use crate::engine::tree::Update;
use crate::error::{Code, Result, SqlError};
use crate::fulltext::{Language, stem};
use crate::index::Key;
use crate::spill::{ListItem, ListSpace, SpillList};
use crate::storage::RowId;
use crate::sync::lock_builtin;
use crate::value::Value;

/// A change to a count: one more, or one less.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// One more.
    Up,
    /// One less.
    Down,
}

/// How far a document's postings were written. It holds the last term
/// anything was written of, whether its statistics were counted, and each
/// term counted with the stem it was counted by. Terms come in order, so
/// every term before the last was done.
struct Progress {
    term: Option<Vec<u8>>,
    counted: bool,
    done: SpillList<Counted>,
}

/// A term whose posting and counts were written, and the stem given with
/// it, if any. Of none, the language is built in, and its stem is found
/// again with no plug-in called.
struct Counted {
    term: Vec<u8>,
    stem: Option<Vec<u8>>,
}

impl ListItem for Counted {
    fn bytes(&self) -> usize {
        size_of::<Counted>().saturating_add(self.term.len()).saturating_add(self.stem.as_ref().map_or(0, Vec::len))
    }
}

/// The record of `counted`. It is the term's length, the term, and then 1
/// and the stem, or 0 if it has none.
fn counted_record(counted: &Counted) -> Vec<u8> {
    let mut out = Vec::with_capacity(counted.bytes());
    put_varint(&mut out, u64::try_from(counted.term.len()).unwrap_or(u64::MAX));
    out.extend_from_slice(&counted.term);
    match &counted.stem {
        Some(stem) => {
            out.push(1);
            out.extend_from_slice(stem);
        }
        None => out.push(0),
    }
    out
}

/// The term counted of a record `counted_record` made.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed.
fn counted_of(record: &[u8]) -> Result<Counted> {
    let (length, rest) = take_varint(record)?;
    let length = usize::try_from(length).map_err(|_| corrupt())?;
    let (term, rest) = rest.split_at_checked(length).ok_or_else(corrupt)?;
    let stem = match rest.split_first() {
        Some((0, [])) => None,
        Some((1, stem)) => Some(stem.to_vec()),
        Some(_) | None => return Err(corrupt()),
    };
    Ok(Counted { term: term.to_vec(), stem })
}

/// \[DESIGN\] A document read ahead of its add (`FullTextIndex::ready`).
pub(super) struct Ready {
    pub(super) key: Key,
    /// Its row and hash, if it has any words.
    pub(super) doc: Option<Doc>,
    pub(super) read: Option<Read>,
}

impl FullTextIndex {
    /// The bytes of the stem of `term`, cut as terms are.
    ///
    /// # Errors
    ///
    /// Of a served language, its call's.
    pub(super) fn stem_of(&self, term: &[u8]) -> Result<Vec<u8>> {
        let word = String::from_utf8_lossy(term);
        Ok(super::document::term_of(&stem(self.reading.language, &word)?, self.most_term).to_vec())
    }

    /// The document `value`, read, its places sorted in a work area.
    ///
    /// # Errors
    ///
    /// As `read`; SQLCODE -916 if it is null, which a counted entry's
    /// document never is.
    pub(super) fn read_document(&self, value: &Value) -> Result<Read> {
        let areas = self.spill.areas();
        read(value, &self.reading, self.most_term, (&areas, self.spill.area))?
            .ok_or_else(|| SqlError::new(Code::Corrupt, "[DESIGN] a full-text index's counted document is null"))
    }

    /// The runs of the terms of `read`.
    pub(super) fn runs(&self, read: Read) -> Runs {
        Runs::new(read, self.tree.max_entry())
    }

    /// The document `value` read before the row lock is taken. Of an index
    /// whose language a plug-in serves, it holds each term's stem too, so
    /// no plug-in is called under the lock (RULES.md R-ERR-4).
    ///
    /// # Errors
    ///
    /// As `read_document` and `stem_of`.
    pub(super) fn prepared(&self, value: &Value) -> Result<Read> {
        if !matches!(self.reading.language, Language::Served(_)) {
            return self.read_document(value);
        }
        self.read_stemmed(value)
    }

    /// The document `value` read, each term's stem with it (`stemmed`).
    ///
    /// # Errors
    ///
    /// As `read_document` and `stem_of`.
    fn read_stemmed(&self, value: &Value) -> Result<Read> {
        let read = self.read_document(value)?;
        let areas = self.spill.areas();
        stemmed(read, &|term| self.stem_of(term), (&areas, self.spill.area))
    }

    /// `insert`. It adds one more count of `key`'s document in `row`, and
    /// writes its entries if it is the first. A null document has none.
    ///
    /// # Errors
    ///
    /// As reading the document; the tree's.
    pub(super) fn add(&self, key: &Key, row: RowId) -> Result<()> {
        let value = single(key)?;
        let Some(hash) = hash_of(value, &self.reading)? else { return Ok(()) };
        let doc = Doc { row, hash };
        // A count only raised needs no read, unless it counts again a
        // document wholly retired (`retired.rs`). One whose entry went, or
        // that was wholly retired, since is read, and tried again.
        let held = self.tree.get(&document_key(doc))?.map(|old| DocumentValue::decode(&old, doc.row)).transpose()?;
        let live = held.is_some_and(|found| lock_builtin(&self.retired).of(doc) < found.count);
        let read = if live { None } else { Some(self.prepared(value)?) };
        self.add_read((value, doc), read)
    }

    /// \[DESIGN\] (RULES.md D1528) The document of `row` under `key` read
    /// ahead of its add, which writes nothing, each term's stem with it,
    /// so the thread adding it stems nothing.
    ///
    /// # Errors
    ///
    /// As `read_stemmed`.
    pub(super) fn ready(&self, key: Key, row: RowId) -> Result<Ready> {
        let value = single(&key)?;
        let Some(hash) = hash_of(value, &self.reading)? else { return Ok(Ready { key, doc: None, read: None }) };
        let read = self.read_stemmed(value)?;
        Ok(Ready { doc: Some(Doc { row, hash }), read: Some(read), key })
    }

    /// Adds the entry `ready` was read of, as `add` adds it.
    ///
    /// # Errors
    ///
    /// As `add`.
    pub(super) fn add_ready(&self, ready: Ready) -> Result<()> {
        let Some(doc) = ready.doc else { return Ok(()) };
        self.add_read((single(&ready.key)?, doc), ready.read)
    }

    /// `add` of `doc`, a document of `value`, of `read`, the document if it
    /// was read. One whose entry went since it was not read is read, and
    /// tried again.
    fn add_read(&self, (value, doc): (&Value, Doc), read: Option<Read>) -> Result<()> {
        self.note_language(value)?;
        if self.add_held(doc, read)? {
            return Ok(());
        }
        let again = self.prepared(value)?;
        self.add_held(doc, Some(again)).map(|_| ())
    }

    /// `add` under the row lock, of `read`, the document if it was read. It
    /// is false, and has changed nothing, if the document's entries are to
    /// be written and it was not read.
    ///
    /// # Errors
    ///
    /// As `post`; the tree's; SQLCODE -900, having changed nothing, if the
    /// row is past what the index numbers (`numbers::numbered`).
    fn add_held(&self, doc: Doc, read: Option<Read>) -> Result<bool> {
        let mut row = self.row_lock(doc.row)?;
        let entry = document_key(doc);
        let docno = match self.found(doc)? {
            Found::Counted(found) => {
                // A count added to a document wholly retired counts it again
                // (`retired.rs`).
                let mut held = lock_builtin(&self.retired);
                let again = held.of(doc) == found.count;
                if again && read.is_none() {
                    return Ok(false);
                }
                self.tree.update(&entry, |_| Ok(Update::Put(DocumentValue { count: found.count.saturating_add(1), ..found }.encode())))?;
                if let (true, Some(read)) = (again, read) {
                    self.left_out(&mut held, read, Step::Down)?;
                }
                return Ok(true);
            }
            Found::Fresh(docno) => docno,
        };
        let Some(read) = read else { return Ok(false) };
        // Seen by a fill beside writers that looked at the row before.
        *row = row.wrapping_add(1);
        self.tree.update(&entry, |_| Ok(Update::Put(DocumentValue { count: 1, docno, length: 0 }.encode())))?;
        let posted = self.post((doc, docno), read);
        if posted.is_err() {
            // Taken back as far as storage lets it; the error given is the
            // write's, which says why.
            let _ = self.tree.delete(&entry);
        }
        posted.map(|()| true)
    }

    /// Writes the entries of `read` as `doc`'s, numbered `docno`. It takes
    /// back what it wrote if it fails.
    ///
    /// # Errors
    ///
    /// As reading the document's runs; the tree's.
    fn post(&self, (doc, docno): (Doc, DocNo), read: Read) -> Result<()> {
        let length = read.length;
        let space = ListSpace {
            limit: self.spill.area.bytes,
            batch: self.spill.area.batch,
            areas: Some(self.spill.areas()),
            ..ListSpace::default()
        };
        let mut progress = Progress { term: None, counted: false, done: SpillList::new(space) };
        let written = self.post_runs(read, docno, &mut progress).and_then(|()| self.post_document(doc, docno, length));
        if written.is_err() {
            // Taken back as far as storage lets it; the error given is the
            // write's.
            let _ = self.undo(docno, progress);
        }
        written
    }

    /// Writes each run of `read`, its chunks past its block and then its
    /// posting in its term's blocks, counted. It keeps `progress`.
    fn post_runs(&self, read: Read, docno: DocNo, progress: &mut Progress) -> Result<()> {
        for event in self.runs(read) {
            let event = event?;
            let begun = match &event {
                Event::Overflow(of, ..) | Event::End(of, ..) => of,
            };
            if progress.term.as_ref() != Some(begun) {
                progress.term = Some(begun.clone());
                progress.counted = false;
            }
            match event {
                Event::Overflow(term, chunk, value) => self.tree.update(&overflow_key(&term, docno, chunk), |_| Ok(Update::Put(value)))?,
                Event::End(term, frequency, inline, stem) => {
                    let places = inline.map_or(Places::Overflow, Places::Inline);
                    {
                        let _term = self.term_lock(&term)?;
                        self.put_posting(&term, Posting { docno, frequency, places })?;
                    }
                    self.count_term(&term, Step::Up, frequency, stem.as_deref())?;
                    progress.counted = true;
                    // A term that cannot be spilled is held all the same,
                    // so the error says nothing undo needs.
                    let _ = progress.done.push(Counted { term, stem }, &mut counted_record);
                }
            }
        }
        Ok(())
    }

    /// Takes back what `post` wrote numbered `docno` up to `progress`. It
    /// takes back each term counted, its postings and its counts by the
    /// stem it was counted by, and then the last term's postings if it was
    /// not counted. It reads no document and calls no plug-in, as it runs
    /// under the row lock (RULES.md R-ERR-4).
    ///
    /// # Errors
    ///
    /// The first of the tree's and the work area's.
    fn undo(&self, docno: DocNo, progress: Progress) -> Result<()> {
        let Progress { term: last, counted, done } = progress;
        let mut first = Ok(());
        for segment in done.into_segments(false, &counted_of) {
            let items = match segment {
                Ok(items) => items,
                Err(e) => {
                    first = first.and(Err(e));
                    continue;
                }
            };
            for each in items {
                first = first
                    .and(self.unpost(&each.term, docno).and_then(|()| self.count_term(&each.term, Step::Down, 0, each.stem.as_deref())));
            }
        }
        if let Some(term) = last
            && !counted
        {
            first = first.and(self.unpost(&term, docno));
        }
        first
    }

    /// Takes the posting of `term` numbered `docno` out of its blocks, and
    /// its places past them.
    fn unpost(&self, term: &[u8], docno: DocNo) -> Result<()> {
        {
            let _term = self.term_lock(term)?;
            self.take_posting(term, docno)?;
        }
        self.delete_overflow(term, docno)
    }

    /// Adds `doc` to the totals, its length to its entry, and its hashed
    /// and number entries. It takes back the totals if what follows fails.
    fn post_document(&self, doc: Doc, docno: DocNo, length: u32) -> Result<()> {
        self.count_totals(Step::Up, length)?;
        let rest = self
            .tree
            .update(&document_key(doc), |old| {
                let found =
                    old.map(|old| DocumentValue::decode(old, doc.row)).transpose()?.unwrap_or(DocumentValue { count: 1, docno, length: 0 });
                Ok(Update::Put(DocumentValue { length, ..found }.encode()))
            })
            .and_then(|()| self.tree.update(&hashed_key(doc), |_| Ok(Update::Put(Vec::new()))))
            .and_then(|()| self.tree.update(&number_key(docno), |_| Ok(Update::Put(number_value(doc, length)))));
        if rest.is_err() {
            // Taken back as far as storage lets it; the error given is the
            // write's.
            let _ = self.tree.delete(&hashed_key(doc));
            let _ = self.count_totals(Step::Down, length);
        }
        rest
    }

    /// Changes `term`'s statistics and its stem's count by `step`, for a
    /// document holding it `frequency` times. `stem` is its stem if it was
    /// read with the document, else it is stemmed here.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if an entry is malformed; as `stem_of`.
    fn count_term(&self, term: &[u8], step: Step, frequency: u32, given: Option<&[u8]>) -> Result<()> {
        self.tree.update(&statistic_key(term), |old| {
            let found = old.map(TermStatistics::decode).transpose()?.unwrap_or_default();
            let documents = stepped(found.documents, step);
            if documents == 0 {
                return Ok(Update::Remove);
            }
            Ok(Update::Put(TermStatistics { documents, most: found.most.max(frequency) }.encode()))
        })?;
        let root = given.map_or_else(|| self.stem_of(term), |of| Ok(of.to_vec()))?;
        self.tree.update(&stem_key(&root, term), |old| {
            let count = stepped(old.map(count_of).transpose()?.unwrap_or_default(), step);
            Ok(if count == 0 { Update::Remove } else { Update::Put(count_value(count)) })
        })
    }

    /// Changes the totals by one document of `length` words, by `step`.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if the entry is malformed.
    fn count_totals(&self, step: Step, length: u32) -> Result<()> {
        self.tree.update(&COUNTS_KEY, |old| {
            let found = old.map(Counts::decode).transpose()?.unwrap_or_default();
            let mut totals = found.totals;
            totals.documents = stepped(totals.documents, step);
            totals.length = match step {
                Step::Up => totals.length.saturating_add(u64::from(length)),
                Step::Down => totals.length.saturating_sub(u64::from(length)),
            };
            Ok(Update::Put(Counts { totals }.encode()))
        })
    }

    /// `remove`. It takes one count of `key`'s document in `row`, and its
    /// entries with the last. It waits for a fill beside writers to end,
    /// which counts a document before it writes its terms (`beside.rs`).
    ///
    /// # Errors
    ///
    /// As reading the document; the tree's; SQLCODE -910 if the fill's lock
    /// is poisoned.
    pub(super) fn take_back(&self, key: &Key, row: RowId) -> Result<()> {
        // A fill beside writers ends first (RULES.md D1568).
        let _building = crate::sync::read(&self.building)?;
        let value = single(key)?;
        let Some(hash) = hash_of(value, &self.reading)? else { return Ok(()) };
        let doc = Doc { row, hash };
        // Only the last count needs a read. One that became the last since
        // is read, and tried again.
        let held = self.tree.get(&document_key(doc))?.map(|old| DocumentValue::decode(&old, doc.row)).transpose()?;
        let read = if held.is_some_and(|found| found.count <= 1) { Some(self.prepared(value)?) } else { None };
        if self.take_held(doc, read)? {
            return Ok(());
        }
        let again = self.prepared(value)?;
        self.take_held(doc, Some(again)).map(|_| ())
    }

    /// `take_back` under the row lock, of `read`, the document if it was
    /// read. It is false, and has changed nothing, if it would take the last
    /// count and the document was not read.
    ///
    /// # Errors
    ///
    /// As `retract`; the tree's.
    fn take_held(&self, doc: Doc, read: Option<Read>) -> Result<bool> {
        let _row = self.row_lock(doc.row)?;
        let (readable, unread, last, count) = (read.is_some(), Cell::new(false), Cell::new(None), Cell::new(0));
        self.tree.update(&document_key(doc), |old| {
            let Some(old) = old else { return Ok(Update::Keep) };
            let found = DocumentValue::decode(old, doc.row)?;
            if found.count > 1 {
                count.set(found.count);
                return Ok(Update::Put(DocumentValue { count: found.count.saturating_sub(1), ..found }.encode()));
            }
            if !readable {
                unread.set(true);
                return Ok(Update::Keep);
            }
            count.set(found.count);
            last.set(Some(found));
            Ok(Update::Remove)
        })?;
        if unread.get() {
            return Ok(false);
        }
        // A retired count is taken first. A document wholly retired leaves
        // the statistics and what they leave out under one lock
        // (`retired.rs`).
        let mut held = lock_builtin(&self.retired);
        let whole = count.get() != 0 && Self::collected(&mut held, doc, count.get());
        let (Some(found), Some(read)) = (last.get(), read) else { return Ok(true) };
        let mut held = whole.then_some(held);
        self.tree.delete(&hashed_key(doc))?;
        self.tree.delete(&number_key(found.docno))?;
        self.count_totals(Step::Down, found.length)?;
        if let Some(held) = held.as_deref_mut() {
            held.total(Step::Down, found.length);
        }
        self.retract(read, found.docno, held.as_deref_mut()).map(|()| true)
    }

    /// Takes back the postings of each term of `read` numbered `docno`, and the
    /// document from their statistics, and from what `held` leaves out of
    /// them, of a document wholly retired. A term's errors do not stop the
    /// others'.
    ///
    /// # Errors
    ///
    /// The first of reading the runs and the tree's.
    fn retract(&self, read: Read, docno: DocNo, mut held: Option<&mut Retired>) -> Result<()> {
        let mut first = Ok(());
        for event in self.runs(read) {
            let taken = match event? {
                Event::End(term, _, _, stem) => {
                    if let Some(held) = held.as_deref_mut() {
                        held.term(&term, Step::Down);
                    }
                    self.unpost(&term, docno).and_then(|()| self.count_term(&term, Step::Down, 0, stem.as_deref()))
                }
                Event::Overflow(..) => Ok(()),
            };
            if first.is_ok() {
                first = taken;
            }
        }
        first
    }
}

/// `count` changed by `step`, never below 0.
fn stepped(count: u64, step: Step) -> u64 {
    match step {
        Step::Up => count.saturating_add(1),
        Step::Down => count.saturating_sub(1),
    }
}
