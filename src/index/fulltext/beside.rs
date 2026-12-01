//! \[DESIGN\] A full-text index's adds beside writers written in pieces on
//! the fill's workers (RULES.md D1568, D1528). A CREATE INDEX build reads
//! each document on the fill's workers into its places and stems, made
//! ready, and the thread filling the index takes them in the order one
//! thread reads them (`db/fill/ordered.rs`), a batch at a time. Each batch
//! is written to the tree the writers change in two passes, each cut
//! into pieces the fill's workers run at once (`PreparedLoad::add_all`).
//!
//! A batch holds each document once, of as many versions as it holds of
//! it, sorted by row and hash, and is cut into pieces at rows' ends, so a
//! row's documents are numbered in one piece in their hashes' order. The
//! counting pass counts each document under its row's stripe lock, and
//! numbers it there by its row as a writer does (`numbers.rs`, RULES.md
//! D1577). One there, a writer's or one of an earlier batch, has the
//! batch's versions added to its count, and is written no more. Any other
//! has its entry written, of the number the least free sequence of its
//! row gives, and makes the records of its hashed and number entries and
//! of each of its terms, as the whole load makes them (`load.rs`). So a
//! writer and the fill beside it, whichever counts a row's document first,
//! give it one number, and it ends one document of one posting for each
//! of its terms, its count the versions both added. Each counting piece
//! keeps its records apart for each writing piece, the one its term's
//! hash chooses, so all of a term's records of the batch go to one
//! writing piece.
//!
//! A writing piece takes its records of each counting piece in their
//! order, so no thread gathers them, and sorts them in memory by their
//! runs. Each term's postings are put in its blocks in the order they
//! came, which is the order of their numbers, row order, under its stripe
//! lock as writers put theirs (`block.rs`). Each term's statistics and
//! stem counts take one change of their entry for each run of records of
//! them. Nothing depends on which thread runs which piece, or how many
//! there are, so the tree's records are those a fill on one thread makes,
//! and with no writer those of the documents added one by one in turn.
//!
//! A document is counted before its terms are written. Until they are,
//! a writer taking back its last count would take back terms not there,
//! and its row's sequence would be free for another document while the
//! batch writes postings under it, so a writer's remove waits for the
//! whole load to end (`FullTextIndex::building`). Adds go on meanwhile, as
//! a document's number is its own and its terms' counts add.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::FullTextIndex;
use super::document::single;
use super::keys::{
    COUNTS_KEY, Counts, DOCNO_BYTES, Doc, DocumentValue, HASHED, NUMBER, OVERFLOW, POSTING, STATISTIC, STEM, TermStatistics, corrupt,
    count_of, count_value, document_key, hashed_key, number_key, number_value,
};
use super::load::{FOUR, doc_head, number_at_end, posting_of, term_at, term_records};
use super::numbers::Found;
use super::postings::Read;
use super::write::Ready;
use crate::engine::tree::Update;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64_with_seed;
use crate::index::{Job, Key, Pieces, Prepared, PreparedLoad};
use crate::spill::Area;
use crate::storage::RowId;
use crate::sync::{lock, write};

/// \[DESIGN\] The pieces of a batch for each thread. A piece that runs long
/// leaves the others its share of a thread to even out among them, so with
/// 4 a thread idles at a batch's end for no more than about a quarter of a
/// piece, while each piece still holds thousands of records.
const PIECES_PER_THREAD: usize = 4;

/// \[DESIGN\] The part of the fill's work area a batch's documents take,
/// by the bytes of their text. A document of ten words, about 60 bytes,
/// is held read as about 340 bytes of places and makes about 800 of
/// records, three for each word, so a batch holds about twenty times its
/// text. A thirty-second keeps that within two thirds of the area, the
/// rest left to the parts the fill's readers hold. A fill holds no grant,
/// so its area is the 4 MiB floor (RULES.md D298), and a batch then holds
/// some two thousand such documents.
const BATCH_SHARE: usize = 32;

/// The seed of the hash choosing a record's writing piece.
const PIECE_SEED: u64 = 0x6669_6c6c_6564_7465;

/// A document of a batch, the versions of it the batch holds, and its
/// document read.
struct Document {
    doc: Doc,
    count: u32,
    read: Read,
}

/// What a counting piece of a batch gave: the second records of the
/// documents not there before, by the writing piece each goes to, how many
/// they are, and their lengths summed.
struct Numbered {
    records: Vec<Vec<Vec<u8>>>,
    documents: u64,
    length: u64,
}

/// \[DESIGN\] A batch of documents to count and number, in pieces, each
/// piece's outcome in its own slot, its second records for `writes`
/// pieces.
struct NumberJob {
    pieces: Vec<Mutex<Vec<Document>>>,
    writes: usize,
    out: Vec<Mutex<Numbered>>,
}

/// \[DESIGN\] A batch's second records, written by pieces each taking its
/// own of every piece that counted them, in their order.
struct WriteJob(Arc<NumberJob>);

/// `items`, sorted by `row`, cut into `pieces` runs as even as they come,
/// none empty, each ending where `row` changes, so the items of a row are
/// in one run.
fn cut<T, R: PartialEq>(items: Vec<T>, pieces: usize, row: impl Fn(&T) -> R) -> Vec<Mutex<Vec<T>>> {
    let size = items.len().div_ceil(pieces.max(1)).max(1);
    let (mut out, mut rest) = (Vec::new(), items.into_iter().peekable());
    while rest.peek().is_some() {
        let mut run: Vec<T> = rest.by_ref().take(size).collect();
        let last = run.last().map(&row);
        while let Some(next) = rest.next_if(|next| Some(row(next)) == last) {
            run.push(next);
        }
        out.push(Mutex::new(run));
    }
    out
}

/// The records of a run whose changes go together, if `record` is of
/// one: a term's postings, which its blocks take in order, or one
/// entry's statistics or stem counts, which add. Any other is alone.
pub(super) fn group_of(record: &[u8]) -> Option<&[u8]> {
    let tail = match record.first().copied() {
        Some(POSTING) => return term_at(record.get(1..)?).ok().and_then(|(term, _)| record.get(..term.len().saturating_add(2))),
        Some(STATISTIC) => DOCNO_BYTES.saturating_add(FOUR),
        Some(STEM) => DOCNO_BYTES,
        Some(_) | None => return None,
    };
    record.get(..record.len().checked_sub(tail)?)
}

/// \[DESIGN\] (RULES.md D1568) Sorts `records` by their runs, each run's
/// records kept in the order they came, so a term's postings are put in
/// the order of the batch, sorted by row, which is their numbers' order,
/// as a fill on one thread puts them.
fn in_runs(records: &mut [Vec<u8>]) {
    records.sort_by(|a, b| group_of(a).unwrap_or(a).cmp(group_of(b).unwrap_or(b)));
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
    /// Adds each document `prepared` gives, read ahead as `ready` reads it,
    /// a batch at a time, its pieces run by `pieces`, each batch's text a
    /// share of the fill's work area `area`.
    ///
    /// # Errors
    ///
    /// As `add_batches`.
    fn add_beside(&self, prepared: &mut dyn Iterator<Item = Result<Prepared>>, (pieces, area): (&dyn Pieces, Area)) -> Result<()> {
        let bytes = area.bytes.checked_div(BATCH_SHARE).unwrap_or_default();
        self.add_batches(prepared, pieces, bytes)
    }

    /// `add_beside`, each batch's text holding `bytes`, one at least.
    ///
    /// # Errors
    ///
    /// The entries' and the tree's, and SQLCODE -910 if the fill's lock is
    /// poisoned.
    pub(super) fn add_batches(
        &self,
        prepared: &mut dyn Iterator<Item = Result<Prepared>>,
        pieces: &dyn Pieces,
        bytes: usize,
    ) -> Result<()> {
        // Held over the whole load: a remove waits for it (see the module).
        let _building = write(&self.building)?;
        loop {
            let batch = self.batch(prepared, bytes.max(1))?;
            if batch.is_empty() {
                return Ok(());
            }
            self.batch_written(batch, pieces)?;
        }
    }

    /// The documents `prepared` gives next, each once, until their text
    /// holds `bytes`. A document of no words has none, as its add adds
    /// nothing, and the language of each is noted as its add notes it.
    ///
    /// # Errors
    ///
    /// The entries'; the tree's, as a language is noted.
    fn batch(&self, prepared: &mut dyn Iterator<Item = Result<Prepared>>, bytes: usize) -> Result<Vec<Document>> {
        let (mut batch, mut held, mut seen) = (Vec::new(), 0_usize, BTreeMap::new());
        while held < bytes {
            let Some(next) = prepared.next() else { break };
            let next = next?;
            held = held.saturating_add(next.bytes());
            let ready = next.work::<Ready>()?;
            let (Some(doc), Some(read)) = (ready.doc, ready.read) else { continue };
            self.note_language(single(&ready.key)?)?;
            if let Some(Document { count, .. }) = seen.get(&doc).and_then(|at: &usize| batch.get_mut(*at)) {
                *count = count.saturating_add(1);
            } else {
                seen.insert(doc, batch.len());
                batch.push(Document { doc, count: 1, read });
            }
        }
        batch.sort_by_key(|document| document.doc);
        Ok(batch)
    }

    /// Counts, numbers and writes `batch`, by `pieces`.
    ///
    /// # Errors
    ///
    /// The tree's and the pieces'.
    fn batch_written(&self, batch: Vec<Document>, pieces: &dyn Pieces) -> Result<()> {
        let writes = pieces.degree().saturating_mul(PIECES_PER_THREAD);
        let cuts = cut(batch, writes, |document| document.doc.row);
        let count = cuts.len();
        let out = (0..count).map(|_| Mutex::new(Numbered { records: Vec::new(), documents: 0, length: 0 })).collect();
        let job = Arc::new(NumberJob { pieces: cuts, writes, out });
        pieces.each(Arc::<NumberJob>::clone(&job), count)?;
        let (mut numbered, mut length) = (0_u64, 0_u64);
        for outcome in &job.out {
            let outcome = lock(outcome)?;
            numbered = numbered.saturating_add(outcome.documents);
            length = length.saturating_add(outcome.length);
        }
        self.count_numbered(numbered, length)?;
        pieces.each(Arc::new(WriteJob(job)), writes)
    }

    /// Adds `documents` documents of `length` words in all to the totals.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -916 if the entry is malformed.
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
        let documents = std::mem::take(&mut *lock(job.pieces.get(n).ok_or_else(unmade)?)?);
        let mut made = Numbered { records: (0..job.writes).map(|_| Vec::new()).collect(), documents: 0, length: 0 };
        for document in documents {
            let length = document.read.length;
            if self.number_one(document, &mut made.records)? {
                made.documents = made.documents.saturating_add(1);
                made.length = made.length.saturating_add(u64::from(length));
            }
        }
        *lock(job.out.get(n).ok_or_else(unmade)?)? = made;
        Ok(())
    }

    /// Counts `document` under its row's lock, numbering it by its row if
    /// it is not there (`FullTextIndex::found`), and puts its second
    /// records in the pieces of `out`. It is false if it is there, whose
    /// count it adds to, a writer's or one an earlier batch wrote.
    ///
    /// # Errors
    ///
    /// The tree's; as reading the document's runs.
    fn number_one(&self, document: Document, out: &mut [Vec<Vec<u8>>]) -> Result<bool> {
        let Document { doc, count, read } = document;
        let length = read.length;
        let docno = {
            let _row = self.row_lock(doc.row)?;
            let (value, docno) = match self.found(doc)? {
                Found::Counted(found) => (DocumentValue { count: found.count.saturating_add(count), ..found }, None),
                Found::Fresh(docno) => (DocumentValue { count, docno, length }, Some(docno)),
            };
            self.tree.update(&document_key(doc), |_| Ok(Update::Put(value.encode())))?;
            docno
        };
        let Some(docno) = docno else { return Ok(false) };
        let mut number = number_key(docno);
        number.extend_from_slice(&number_value(doc, length));
        let mut made = vec![hashed_key(doc), number];
        for event in self.runs(read) {
            let first = self.event_record(doc, event)?;
            let (_, kind, rest) = doc_head(&first)?;
            made.append(&mut term_records(kind, rest, docno)?);
        }
        for record in made {
            if let Some(piece) = out.get_mut(piece_of(&record, out.len())) {
                piece.push(record);
            }
        }
        Ok(true)
    }

    /// Writes piece `n` of `job`, its records taken from each counting
    /// piece in turn and sorted by their runs, a run at a time.
    ///
    /// # Errors
    ///
    /// As `write_run`, and SQLCODE -910 for a piece it has not.
    fn write_piece(&self, WriteJob(job): &WriteJob, n: usize) -> Result<()> {
        let mut records = Vec::new();
        for counted in &job.out {
            records.append(lock(counted)?.records.get_mut(n).ok_or_else(unmade)?);
        }
        in_runs(&mut records);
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

    /// Puts `run`, one term's postings in the order they were read, in its
    /// blocks, under its stripe lock (`put_postings`).
    ///
    /// # Errors
    ///
    /// As `put_posting`.
    fn put_run(&self, run: &[Vec<u8>]) -> Result<()> {
        let (term, _) = posting_of(run.first().ok_or_else(corrupt)?)?;
        let postings = run.iter().map(|record| posting_of(record).map(|(_, posting)| posting)).collect::<Result<Vec<_>>>()?;
        let _term = self.term_lock(term)?;
        self.put_postings(term, postings)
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

/// \[DESIGN\] (RULES.md D1528, D1568) Its add beside writers split in two.
/// Its document is read into its places and stems ahead
/// (`FullTextIndex::ready`), and added in turn, or a batch at a time in
/// pieces on the fill's workers.
impl PreparedLoad for FullTextIndex {
    fn prepare(&self, (key, row): (Key, RowId)) -> Result<Prepared> {
        let bytes = crate::spill::row_bytes(&key.0);
        Ok(Prepared::new(self.ready(key, row)?, bytes))
    }

    fn add_prepared(&self, prepared: Prepared) -> Result<()> {
        self.add_ready(prepared.work::<Ready>()?)
    }

    fn add_all(&self, prepared: &mut dyn Iterator<Item = Result<Prepared>>, work: (&dyn Pieces, Area)) -> Result<()> {
        self.add_beside(prepared, work)
    }

    fn piece(&self, job: &Job, n: usize) -> Result<()> {
        self.beside_piece(job, n)
    }
}

// Unit tests of the cuts of a batch, the runs of second records and the
// pieces they go to (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
