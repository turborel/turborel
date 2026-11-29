//! \[DESIGN\] A full-text index's entries written and taken back (RULES.md
//! D86, D29). Each (document hash, row) pair is counted, one for each
//! version holding it. The insert that makes the count one writes the
//! document's postings and adds it to its terms' statistics, their stems'
//! counts and the totals. The remove that takes the last count reads the
//! document again and takes all of that back. Either reads the document
//! as it streams, its places sorted in a work area (`postings.rs`, D38).
//! It reads it before it takes the row's lock, and of an index whose
//! language a plug-in serves it reads each term's stem then too. So no
//! plug-in is called under the lock (RULES.md R-ERR-4). The one exception
//! is a failed insert's undo, which reads the document again under it.
//!
//! A document is numbered when first counted, from the totals entry's
//! next number, which is never given again (`keys.rs`), and its postings
//! go in each term's blocks under that number (`block.rs`).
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
//! because a failed change has not been made (`Index`).

use std::cell::Cell;

use super::FullTextIndex;
use super::block::{Places, Posting};
use super::document::{hash_of, single};
use super::keys::{
    COUNTS_KEY, Counts, Doc, DocumentValue, TermStatistics, count_of, count_value, document_key, hashed_key, number_key, number_value,
    overflow_key, statistic_key, stem_key,
};
use super::postings::{Event, Read, Runs, read, stemmed};
use crate::engine::tree::Update;
use crate::error::{Code, Result, SqlError};
use crate::fulltext::{Language, stem};
use crate::index::Key;
use crate::storage::RowId;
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
/// anything was written of, and whether its statistics were counted. Terms come in
/// order, so every term before it was done.
#[derive(Default)]
struct Progress {
    term: Option<Vec<u8>>,
    counted: bool,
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
    fn prepared(&self, value: &Value) -> Result<Read> {
        let read = self.read_document(value)?;
        if !matches!(self.reading.language, Language::Served(_)) {
            return Ok(read);
        }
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
        self.note_language(value)?;
        // A count only raised needs no read. One whose entry went since is
        // read, and tried again.
        let read = if self.tree.get(&document_key(doc))?.is_some() { None } else { Some(self.prepared(value)?) };
        if self.add_held(value, doc, read)? {
            return Ok(());
        }
        let again = self.prepared(value)?;
        self.add_held(value, doc, Some(again)).map(|_| ())
    }

    /// `add` under the row lock, of `read`, the document if it was read. It
    /// is false, and has changed nothing, if the document's entries are to
    /// be written and it was not read.
    ///
    /// # Errors
    ///
    /// As `post`; the tree's.
    fn add_held(&self, value: &Value, doc: Doc, read: Option<Read>) -> Result<bool> {
        let _row = self.row_lock(doc.row)?;
        let entry = document_key(doc);
        if let Some(old) = self.tree.get(&entry)? {
            let found = DocumentValue::decode(&old)?;
            self.tree.update(&entry, |_| Ok(Update::Put(DocumentValue { count: found.count.saturating_add(1), ..found }.encode())))?;
            return Ok(true);
        }
        let Some(read) = read else { return Ok(false) };
        let docno = self.next_docno()?;
        self.tree.update(&entry, |_| Ok(Update::Put(DocumentValue { count: 1, docno, length: 0 }.encode())))?;
        let posted = self.post(value, (doc, docno), read);
        if posted.is_err() {
            // Taken back as far as storage lets it; the error given is the
            // write's, which says why. Its number is not given again.
            let _ = self.tree.delete(&entry);
        }
        posted.map(|()| true)
    }

    /// The next document number, taken from the totals entry.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if the entry is malformed.
    fn next_docno(&self) -> Result<u64> {
        let given = Cell::new(0_u64);
        self.tree.update(&COUNTS_KEY, |old| {
            let found = old.map(Counts::decode).transpose()?.unwrap_or_default();
            given.set(found.next);
            Ok(Update::Put(Counts { next: found.next.saturating_add(1), ..found }.encode()))
        })?;
        Ok(given.get())
    }

    /// Writes the entries of `read`, the document `value`, as `doc`'s,
    /// numbered `docno`. It takes back what it wrote if it fails.
    ///
    /// # Errors
    ///
    /// As reading the document's runs; the tree's.
    fn post(&self, value: &Value, (doc, docno): (Doc, u64), read: Read) -> Result<()> {
        let length = read.length;
        let mut progress = Progress::default();
        let written = self.post_runs(read, docno, &mut progress).and_then(|()| self.post_document(doc, docno, length));
        if written.is_err() {
            // Taken back as far as storage lets it; the error given is the
            // write's.
            let _ = self.undo(value, docno, &progress);
        }
        written
    }

    /// Writes each run of `read`, its chunks past its block and then its
    /// posting in its term's blocks, counted. It keeps `progress`.
    fn post_runs(&self, read: Read, docno: u64, progress: &mut Progress) -> Result<()> {
        for event in self.runs(read) {
            let event = event?;
            let begun = match &event {
                Event::Overflow(of, ..) | Event::End(of, ..) => of,
            };
            if progress.term.as_ref() != Some(begun) {
                *progress = Progress { term: Some(begun.clone()), counted: false };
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
                }
            }
        }
        Ok(())
    }

    /// Takes back what `post` wrote of `value` numbered `docno` up to
    /// `progress`. It reads the document again and takes back each term
    /// before the last done, then the last's postings, and its count if
    /// made. It runs under the row lock, so it is the one read of a
    /// document made under it.
    ///
    /// # Errors
    ///
    /// As reading the document; the first of the tree's.
    fn undo(&self, value: &Value, docno: u64, progress: &Progress) -> Result<()> {
        let Some(last) = progress.term.as_deref() else { return Ok(()) };
        let mut first = Ok(());
        for event in self.runs(self.read_document(value)?) {
            let Event::End(term, ..) = event? else { continue };
            if term.as_slice() > last {
                break;
            }
            let counted = term.as_slice() < last || progress.counted;
            let taken = self.unpost(&term, docno).and_then(|()| if counted { self.count_term(&term, Step::Down, 0, None) } else { Ok(()) });
            if first.is_ok() {
                first = taken;
            }
        }
        first
    }

    /// Takes the posting of `term` numbered `docno` out of its blocks, and
    /// its places past them.
    fn unpost(&self, term: &[u8], docno: u64) -> Result<()> {
        {
            let _term = self.term_lock(term)?;
            self.take_posting(term, docno)?;
        }
        self.delete_overflow(term, docno)
    }

    /// Adds `doc` to the totals, its length to its entry, and its hashed
    /// and number entries. It takes back the totals if what follows fails.
    fn post_document(&self, doc: Doc, docno: u64, length: u32) -> Result<()> {
        self.count_totals(Step::Up, length)?;
        let rest = self
            .tree
            .update(&document_key(doc), |old| {
                let found = old.map(DocumentValue::decode).transpose()?.unwrap_or(DocumentValue { count: 1, docno, length: 0 });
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
            Ok(Update::Put(Counts { totals, ..found }.encode()))
        })
    }

    /// `remove`. It takes one count of `key`'s document in `row`, and its
    /// entries with the last.
    ///
    /// # Errors
    ///
    /// As reading the document; the tree's.
    pub(super) fn take_back(&self, key: &Key, row: RowId) -> Result<()> {
        let value = single(key)?;
        let Some(hash) = hash_of(value, &self.reading)? else { return Ok(()) };
        let doc = Doc { row, hash };
        // Only the last count needs a read. One that became the last since
        // is read, and tried again.
        let held = self.tree.get(&document_key(doc))?.map(|old| DocumentValue::decode(&old)).transpose()?;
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
        let (readable, unread, last) = (read.is_some(), Cell::new(false), Cell::new(None));
        self.tree.update(&document_key(doc), |old| {
            let Some(old) = old else { return Ok(Update::Keep) };
            let found = DocumentValue::decode(old)?;
            if found.count > 1 {
                return Ok(Update::Put(DocumentValue { count: found.count.saturating_sub(1), ..found }.encode()));
            }
            if !readable {
                unread.set(true);
                return Ok(Update::Keep);
            }
            last.set(Some(found));
            Ok(Update::Remove)
        })?;
        if unread.get() {
            return Ok(false);
        }
        let (Some(found), Some(read)) = (last.get(), read) else { return Ok(true) };
        self.tree.delete(&hashed_key(doc))?;
        self.tree.delete(&number_key(found.docno))?;
        self.count_totals(Step::Down, found.length)?;
        self.retract(read, found.docno).map(|()| true)
    }

    /// Takes back the postings of each term of `read` numbered `docno`, and the
    /// document from their statistics. A term's errors do not stop the
    /// others'.
    ///
    /// # Errors
    ///
    /// The first of reading the runs and the tree's.
    fn retract(&self, read: Read, docno: u64) -> Result<()> {
        let mut first = Ok(());
        for event in self.runs(read) {
            let taken = match event? {
                Event::End(term, _, _, stem) => {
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
