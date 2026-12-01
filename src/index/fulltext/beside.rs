//! \[DESIGN\] A full-text index filled beside writers, from its first
//! records sorted (RULES.md D1568, D1521). A CREATE INDEX build reads each
//! document on the fill's workers into the first records of the whole load
//! (`load.rs`), sorted by document. The documents are then taken in that
//! order a batch at a time, and each batch is written to the tree the
//! writers change in two passes, each cut into pieces the fill's workers
//! run at once (`SortedLoad::load_pieces`).
//!
//! The first numbers the batch's documents. The batch takes as many
//! document numbers from the totals entry at once as it holds documents,
//! the numbers then given in order. Each document is counted under its
//! row's stripe lock. One a writer added meanwhile has the build's
//! versions added to its count, and its number goes unused, as a number is
//! never given again. Any other has its entry written, and makes the
//! second records of the whole load, of its hashed and number entries and
//! of each of its terms. Each record goes to the piece of the second pass
//! its term's hash chooses, so all of a term's records of the batch go to
//! one piece, in the order of their numbers.
//!
//! The second sorts each piece's records in memory and writes them. Each
//! term's postings are put in its blocks in the order of their numbers
//! under its stripe lock, as writers put theirs (`block.rs`). Each term's
//! statistics and stem counts take one change of their entry for each run
//! of records of them. The batches end one after another, so a term's
//! postings of all of them are put in the order of their numbers too.
//! Nothing depends on which thread runs which piece, or how many there
//! are, so the tree's records are those a fill on one thread makes.
//!
//! A document is counted before its terms are written. Until they are,
//! a writer taking back its last count would take back terms not there,
//! so a writer's remove waits for the whole load to end
//! (`FullTextIndex::building`). Adds go on meanwhile, as a document's
//! number is its own and its terms' counts add.

use std::cell::Cell;
use std::iter::Peekable;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use super::FullTextIndex;
use super::keys::{
    COUNTS_KEY, Counts, DOCNO_BYTES, Doc, DocumentValue, HASHED, NUMBER, OVERFLOW, POSTING, STATISTIC, STEM, TermStatistics, corrupt,
    count_of, count_value, document_key, hashed_key, number_key, number_value,
};
use super::load::{DOC_BYTES, FOUR, OF_DOCUMENT, doc_head, number_at_end, number_at_head, posting_of, term_at, term_records};
use crate::engine::tree::Update;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64_with_seed;
use crate::index::{Job, Pieces};
use crate::spill::{Area, Records, WorkAreas};
use crate::sync::{lock, write};

/// \[DESIGN\] The pieces of a batch for each thread. A piece that runs long
/// leaves the others its share of a thread to even out among them, so with
/// 4 a thread idles at a batch's end for no more than about a quarter of a
/// piece, while each piece still holds thousands of records.
const PIECES_PER_THREAD: usize = 4;

/// \[DESIGN\] The part of the work area a batch's first records take. A
/// batch holds them and the second records they make, about three for
/// each posting, each about the size of the posting's first record, so
/// about four times its bytes. A sixteenth keeps that within a quarter
/// of the area, beside the merge of the first sort's runs it is read from.
const BATCH_SHARE: usize = 16;

/// The seed of the hash choosing a record's piece of the second pass.
const PIECE_SEED: u64 = 0x6669_6c6c_6564_7465;

/// A document of the first sort, its versions counted, and the first
/// records of its terms.
struct Document {
    doc: Doc,
    count: u32,
    length: u32,
    terms: Vec<Vec<u8>>,
}

/// What a piece of a batch of documents gave: the second records of
/// those not there before, by the piece of the second pass each goes to,
/// how many they are, and their lengths summed.
struct Numbered {
    records: Vec<Vec<Vec<u8>>>,
    documents: u64,
    length: u64,
}

/// \[DESIGN\] A batch of documents to count and number, from `base` on, cut
/// at `cuts`, each piece's outcome in its slot, its second records for
/// `writes` pieces.
struct NumberJob {
    documents: Vec<Document>,
    base: u64,
    cuts: Vec<Range<usize>>,
    writes: usize,
    out: Mutex<Vec<Option<Numbered>>>,
}

/// \[DESIGN\] A batch's second records, by the piece that writes them.
struct WriteJob {
    pieces: Vec<Mutex<Vec<Vec<u8>>>>,
}

/// The documents of the first records, read in order.
struct Documents {
    records: Peekable<Records>,
}

impl Documents {
    /// The next document, its versions counted and its terms' records
    /// alike kept once, or none past the last.
    fn next_document(&mut self) -> Option<Result<Document>> {
        let record = match self.records.next()? {
            Ok(record) => record,
            Err(e) => return Some(Err(e)),
        };
        Some(self.document(&record))
    }

    /// The document whose first record is `record`.
    fn document(&mut self, record: &[u8]) -> Result<Document> {
        let (doc, kind, rest) = doc_head(record)?;
        if kind != OF_DOCUMENT {
            return Err(corrupt());
        }
        let (length, _) = number_at_head(rest)?;
        let mut count = 1_u32;
        while self.records.next_if(|next| next.as_ref().is_ok_and(|n| n.as_slice() == record)).is_some() {
            count = count.saturating_add(1);
        }
        let head = record.get(..DOC_BYTES).ok_or_else(corrupt)?;
        let mut terms: Vec<Vec<u8>> = Vec::new();
        while let Some(next) = self.records.next_if(|next| next.as_ref().is_ok_and(|n| n.get(..DOC_BYTES) == Some(head))) {
            let next = next?;
            if terms.last() != Some(&next) {
                terms.push(next);
            }
        }
        Ok(Document { doc, count, length, terms })
    }

    /// The documents that follow, until their records hold `bytes`.
    fn batch(&mut self, bytes: usize) -> Result<Vec<Document>> {
        let (mut batch, mut held) = (Vec::new(), 0_usize);
        while held < bytes {
            let Some(document) = self.next_document() else { break };
            let document = document?;
            held = document.terms.iter().fold(held.saturating_add(DOC_BYTES), |held, term| held.saturating_add(term.len()));
            batch.push(document);
        }
        Ok(batch)
    }
}

/// `len` items cut into `pieces` ranges as even as they come, none empty.
fn even_cuts(len: usize, pieces: usize) -> Vec<Range<usize>> {
    let pieces = pieces.clamp(1, len.max(1));
    let size = len.div_ceil(pieces).max(1);
    (0..len).step_by(size).map(|start| start..start.saturating_add(size).min(len)).collect()
}

/// The records of a run whose changes go together, if `record` is of
/// one: a term's postings, which its blocks take in order, or one
/// entry's statistics or stem counts, which add. Any other is alone.
fn group_of(record: &[u8]) -> Option<&[u8]> {
    let tail = match record.first().copied() {
        Some(POSTING) => return term_at(record.get(1..)?).ok().and_then(|(term, _)| record.get(..term.len().saturating_add(2))),
        Some(STATISTIC) => DOCNO_BYTES.saturating_add(FOUR),
        Some(STEM) => DOCNO_BYTES,
        Some(_) | None => return None,
    };
    record.get(..record.len().checked_sub(tail)?)
}

/// Whether `a` and `b`, one after the other, are of one run.
fn same_run(a: &[u8], b: &[u8]) -> bool {
    group_of(a).is_some_and(|group| group_of(b) == Some(group))
}

/// The end of the run of `records` beginning at `at`.
fn run_end(records: &[Vec<u8>], at: usize) -> usize {
    let mut end = at.saturating_add(1);
    while let (Some(last), Some(next)) = (records.get(end.saturating_sub(1)), records.get(end)) {
        if !same_run(last, next) {
            break;
        }
        end = end.saturating_add(1);
    }
    end
}

/// The piece of `writes` that writes `record`, of its run's hash, so a
/// run's records of a batch go to one piece.
fn piece_of(record: &[u8], writes: usize) -> usize {
    let hash = xxh3_64_with_seed(group_of(record).unwrap_or(record), PIECE_SEED);
    usize::try_from(hash.checked_rem(u64::try_from(writes.max(1)).unwrap_or(1)).unwrap_or_default()).unwrap_or_default()
}

/// The error of a piece that left no outcome.
fn unmade() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a piece of a full-text index's fill left no outcome")
}

impl FullTextIndex {
    /// Fills it beside writers from `by_document`, the first records in
    /// order, in an area of `work`, its pieces run by `pieces`.
    ///
    /// # Errors
    ///
    /// The records', the work area's and the tree's.
    pub(super) fn load_beside(&self, by_document: Records, (_, area): (&WorkAreas, Area), pieces: &dyn Pieces) -> Result<()> {
        // Held over the whole load: a remove waits for it (see the module).
        let _building = write(&self.building)?;
        let bytes = area.bytes.checked_div(BATCH_SHARE).unwrap_or_default().max(area.batch).max(1);
        let mut documents = Documents { records: by_document.peekable() };
        while self.batch_written(&mut documents, bytes, pieces)? {}
        self.write_languages()
    }

    /// Counts, numbers and writes the next batch of `documents`, of about
    /// `bytes`, by `pieces`. It is false past the last.
    fn batch_written(&self, documents: &mut Documents, bytes: usize, pieces: &dyn Pieces) -> Result<bool> {
        let batch = documents.batch(bytes)?;
        if batch.is_empty() {
            return Ok(false);
        }
        let base = self.reserve(u64::try_from(batch.len()).unwrap_or(u64::MAX))?;
        let writes = pieces.degree().saturating_mul(PIECES_PER_THREAD);
        let cuts = even_cuts(batch.len(), writes);
        let count = cuts.len();
        let job = Arc::new(NumberJob { documents: batch, base, out: Mutex::new((0..count).map(|_| None).collect()), cuts, writes });
        pieces.each(Arc::<NumberJob>::clone(&job), count)?;
        let outcomes = std::mem::take(&mut *lock(&job.out)?);
        let mut records: Vec<Vec<Vec<u8>>> = (0..writes).map(|_| Vec::new()).collect();
        let (mut numbered, mut length) = (0_u64, 0_u64);
        for outcome in outcomes {
            let outcome = outcome.ok_or_else(unmade)?;
            for (into, mut from) in records.iter_mut().zip(outcome.records) {
                into.append(&mut from);
            }
            numbered = numbered.saturating_add(outcome.documents);
            length = length.saturating_add(outcome.length);
        }
        self.count_numbered(numbered, length)?;
        pieces.each(Arc::new(WriteJob { pieces: records.into_iter().map(Mutex::new).collect() }), writes)?;
        Ok(true)
    }

    /// Takes `count` document numbers from the totals entry, the first of
    /// which it gives.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if the entry is malformed.
    fn reserve(&self, count: u64) -> Result<u64> {
        let given = Cell::new(0_u64);
        self.tree.update(&COUNTS_KEY, |old| {
            let found = old.map(Counts::decode).transpose()?.unwrap_or_default();
            given.set(found.next);
            Ok(Update::Put(Counts { next: found.next.saturating_add(count), ..found }.encode()))
        })?;
        Ok(given.get())
    }

    /// Adds `documents` documents of `length` words in all to the totals.
    ///
    /// # Errors
    ///
    /// As `reserve`.
    fn count_numbered(&self, documents: u64, length: u64) -> Result<()> {
        if documents == 0 {
            return Ok(());
        }
        self.tree.update(&COUNTS_KEY, |old| {
            let mut found = old.map(Counts::decode).transpose()?.unwrap_or_default();
            found.totals.documents = found.totals.documents.saturating_add(documents);
            found.totals.length = found.totals.length.saturating_add(length);
            Ok(Update::Put(found.encode()))
        })
    }

    /// Counts and numbers piece `n` of `job`, keeping what it gave in its
    /// slot.
    ///
    /// # Errors
    ///
    /// As `number_one`, and SQLCODE -910 for a piece it has not.
    fn number_piece(&self, job: &NumberJob, n: usize) -> Result<()> {
        let range = job.cuts.get(n).cloned().ok_or_else(unmade)?;
        let mut made = Numbered { records: (0..job.writes).map(|_| Vec::new()).collect(), documents: 0, length: 0 };
        for (at, document) in job.documents.get(range.clone()).ok_or_else(unmade)?.iter().enumerate() {
            let docno = job.base.saturating_add(u64::try_from(range.start.saturating_add(at)).unwrap_or(u64::MAX));
            if self.number_one(document, docno, &mut made.records)? {
                made.documents = made.documents.saturating_add(1);
                made.length = made.length.saturating_add(u64::from(document.length));
            }
        }
        if let Some(slot) = lock(&job.out)?.get_mut(n) {
            *slot = Some(made);
        }
        Ok(())
    }

    /// Counts `document` under its row's lock, numbered `docno` if it is
    /// not there, and pushes its second records onto `out`. It is false
    /// if a writer added it meanwhile, whose count it adds to.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if a record or an entry is malformed.
    fn number_one(&self, document: &Document, docno: u64, out: &mut [Vec<Vec<u8>>]) -> Result<bool> {
        let Document { doc, count, length, .. } = *document;
        let there = Cell::new(false);
        {
            let _row = self.row_lock(doc.row)?;
            self.tree.update(&document_key(doc), |old| {
                let value = match old.map(DocumentValue::decode).transpose()? {
                    Some(found) => {
                        there.set(true);
                        DocumentValue { count: found.count.saturating_add(count), ..found }
                    }
                    None => DocumentValue { count, docno, length },
                };
                Ok(Update::Put(value.encode()))
            })?;
        }
        if there.get() {
            return Ok(false);
        }
        let mut number = number_key(docno);
        number.extend_from_slice(&number_value(doc, length));
        let mut made = vec![hashed_key(doc), number];
        for record in &document.terms {
            let (_, kind, rest) = doc_head(record)?;
            made.append(&mut term_records(kind, rest, docno)?);
        }
        for record in made {
            if let Some(piece) = out.get_mut(piece_of(&record, out.len())) {
                piece.push(record);
            }
        }
        Ok(true)
    }

    /// Writes piece `n` of `job`, its records sorted by key, a run at a
    /// time.
    ///
    /// # Errors
    ///
    /// As `write_run`, and SQLCODE -910 for a piece it has not.
    fn write_piece(&self, job: &WriteJob, n: usize) -> Result<()> {
        let mut records = std::mem::take(&mut *lock(job.pieces.get(n).ok_or_else(unmade)?)?);
        records.sort_unstable();
        let mut at = 0_usize;
        while at < records.len() {
            let end = run_end(&records, at);
            self.write_run(records.get(at..end).unwrap_or_default())?;
            at = end;
        }
        Ok(())
    }

    /// Writes `run`, second records of one run (`group_of`).
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if a record is malformed.
    fn write_run(&self, run: &[Vec<u8>]) -> Result<()> {
        let first = run.first().ok_or_else(corrupt)?;
        match first.first().copied() {
            Some(POSTING) => self.put_run(run),
            Some(STATISTIC) => {
                let key = group_of(first).ok_or_else(corrupt)?;
                let most = run.iter().try_fold(0_u32, |most, record| Ok::<u32, SqlError>(most.max(number_at_end(record)?.1)))?;
                let documents = u64::try_from(run.len()).unwrap_or(u64::MAX);
                self.tree.update(key, |old| {
                    let found = old.map(TermStatistics::decode).transpose()?.unwrap_or_default();
                    let stats = TermStatistics { documents: found.documents.saturating_add(documents), most: found.most.max(most) };
                    Ok(Update::Put(stats.encode()))
                })
            }
            Some(STEM) => {
                let key = group_of(first).ok_or_else(corrupt)?;
                let documents = u64::try_from(run.len()).unwrap_or(u64::MAX);
                self.tree.update(key, |old| {
                    Ok(Update::Put(count_value(old.map(count_of).transpose()?.unwrap_or_default().saturating_add(documents))))
                })
            }
            Some(OVERFLOW) => {
                let (rest, length) = number_at_end(first)?;
                let at = rest.len().checked_sub(usize::try_from(length).map_err(|_| corrupt())?).ok_or_else(corrupt)?;
                let (key, value) = rest.split_at_checked(at).ok_or_else(corrupt)?;
                self.tree.update(key, |_| Ok(Update::Put(value.to_vec())))
            }
            Some(HASHED) => self.tree.update(first, |_| Ok(Update::Put(Vec::new()))),
            Some(NUMBER) => {
                let (key, value) = first.split_at_checked(1_usize.saturating_add(DOCNO_BYTES)).ok_or_else(corrupt)?;
                self.tree.update(key, |_| Ok(Update::Put(value.to_vec())))
            }
            Some(_) | None => Err(corrupt()),
        }
    }

    /// Puts `run`, one term's postings in the order of their numbers, in
    /// its blocks, under its stripe lock.
    ///
    /// # Errors
    ///
    /// As `put_posting`.
    fn put_run(&self, run: &[Vec<u8>]) -> Result<()> {
        let (term, _) = posting_of(run.first().ok_or_else(corrupt)?)?;
        let _term = self.term_lock(term)?;
        for record in run {
            let (_, posting) = posting_of(record)?;
            self.put_posting(term, posting)?;
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1568) Runs piece `n` of `job`, a batch of either
    /// pass.
    ///
    /// # Errors
    ///
    /// The piece's, and SQLCODE -910 for a job of no pass of its.
    pub(super) fn beside_piece(&self, job: &Job, n: usize) -> Result<()> {
        if let Some(job) = job.downcast_ref::<NumberJob>() {
            return self.number_piece(job, n);
        }
        let job = job
            .downcast_ref::<WriteJob>()
            .ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a full-text index ran a piece of a job not its own"))?;
        self.write_piece(job, n)
    }
}

// Unit tests of the cuts of a batch, the runs of second records and the
// pieces they go to (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
