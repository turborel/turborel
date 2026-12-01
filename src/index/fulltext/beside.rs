//! \[DESIGN\] A full-text index's adds beside writers written in pieces on
//! the fill's workers (RULES.md D1568, D1528). A CREATE INDEX build reads
//! each document on the fill's workers into its places and stems, made
//! ready, and the thread filling the index takes them in the order one
//! thread reads them (`db/fill/ordered.rs`), a batch at a time. Each batch
//! is written to the tree the writers change in three passes, each cut
//! into pieces the fill's workers run at once (`PreparedLoad::add_all`).
//!
//! A batch holds each document once, of as many versions as it holds of
//! it. Its documents are first looked for in pieces, and it takes as many
//! numbers from the totals entry at once as it holds documents not there,
//! given out to them in order. The thread filling the index then counts
//! every document, their entries written in key order a leaf at a time
//! under every row stripe lock (`FullTextIndex::counted`). One there, a
//! writer's or one of an earlier batch, has the batch's versions added to
//! its count. One a writer added since it was looked for does too, and its
//! number goes unused, as a number is never given again. Any other has its
//! entry written. The counting pass then makes, with no lock and no write,
//! the records of the hashed and number entries and of each term of each
//! document numbered, as the whole load makes them (`load.rs`). Each
//! counting piece keeps its
//! records apart for each writing piece, the one its term's hash chooses,
//! so all of a term's records of the batch go to one writing piece. A
//! posting goes by its term's lock stripe, so no two writing pieces wait
//! on one stripe.
//!
//! A writing piece takes its records of each counting piece in their
//! order, so no thread gathers them, and sorts them in memory by their
//! runs. Each term's postings are put in its blocks in the order the
//! documents were read, under its stripe lock as writers put theirs
//! (`block.rs`), since a block splits by the order its postings come in.
//! Each term's statistics and stem counts take one change of their entry
//! for each run of records of them. A batch's writes run on the fill's
//! workers while the thread filling the index reads the next batch
//! (`Pieces::begin`), and end before that batch is looked for, so the
//! batches are written one after another, and a term's postings of all
//! of them are put in the order read too.
//! Nothing depends on which thread runs which piece, or how many there
//! are, so the tree's records are those a fill on one thread makes, and
//! with no writer those of the documents added one by one in turn.
//!
//! A document is counted before its terms are written. Until they are,
//! a writer taking back its last count would take back terms not there,
//! so a writer's remove waits for the whole load to end
//! (`FullTextIndex::building`). Adds go on meanwhile, as a document's
//! number is its own and its terms' counts add.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use super::document::single;
use super::keys::{
    COUNTS_KEY, Counts, DOCNO_BYTES, Doc, DocumentValue, HASHED, NUMBER, OVERFLOW, POSTING, STATISTIC, STEM, TermStatistics, corrupt,
    count_of, count_value, document_key, hashed_key, number_key, number_value,
};
use super::load::{FOUR, doc_head, number_at_end, posting_of, term_at, term_records};
use super::postings::Read;
use super::write::Ready;
use super::{FullTextIndex, term_stripe};
use crate::engine::tree::Update;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64_with_seed;
use crate::index::{Begun, Job, Key, Pieces, Prepared, PreparedLoad};
use crate::spill::Area;
use crate::storage::RowId;
use crate::sync::{lock, lock_builtin, write};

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

/// A document of a batch, the versions of it the batch holds, its
/// document read, and its number if it was not there when looked for.
struct Document {
    doc: Doc,
    count: u32,
    read: Read,
    docno: Option<u64>,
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

/// \[DESIGN\] A batch of documents to look for before they are numbered.
struct LookJob(Arc<NumberJob>);

/// \[DESIGN\] A batch's second records, written by pieces each taking its
/// own of every piece that counted them, in their order.
struct WriteJob(Arc<NumberJob>);

/// `items` cut into `pieces` runs as even as they come, none empty.
fn cut<T>(items: Vec<T>, pieces: usize) -> Vec<Mutex<Vec<T>>> {
    let size = items.len().div_ceil(pieces.max(1)).max(1);
    let (mut out, mut rest) = (Vec::new(), items.into_iter().peekable());
    while rest.peek().is_some() {
        out.push(Mutex::new(rest.by_ref().take(size).collect()));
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
/// the order the documents were read, as a fill on one thread puts them,
/// whatever their numbers.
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

/// \[DESIGN\] (RULES.md D1568) The piece of `writes` that writes `record`,
/// so a run's records of a batch go to one piece. A posting goes by its
/// term's lock stripe, so no two pieces put postings under one stripe and
/// a piece waits on that lock only for a writer. Any other goes by its
/// run's hash.
fn piece_of(record: &[u8], writes: usize) -> usize {
    if let Some(term) = posting_term(record) {
        return term_stripe(term).checked_rem(writes.max(1)).unwrap_or_default();
    }
    let hash = xxh3_64_with_seed(group_of(record).unwrap_or(record), PIECE_SEED);
    usize::try_from(hash.checked_rem(u64::try_from(writes.max(1)).unwrap_or(1)).unwrap_or_default()).unwrap_or_default()
}

/// The term of `record` if it is a posting.
fn posting_term(record: &[u8]) -> Option<&[u8]> {
    let (&POSTING, rest) = record.split_first()? else { return None };
    term_at(rest).ok().map(|(term, _)| term)
}

/// The error of a document gone since a fill looked for it.
fn gone() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a full-text document a fill found was taken back beside it")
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
        let mut writing = Begun::done();
        loop {
            // The next batch is read while the last is written.
            let batch = self.batch(prepared, bytes.max(1));
            writing.end()?;
            let batch = batch?;
            if batch.is_empty() {
                return Ok(());
            }
            writing = self.batch_begun(batch, pieces)?;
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
                batch.push(Document { doc, count: 1, read, docno: None });
            }
        }
        Ok(batch)
    }

    /// Counts and numbers `batch`, by `pieces`, and begins its writes.
    ///
    /// # Errors
    ///
    /// The tree's and the pieces'.
    fn batch_begun(&self, batch: Vec<Document>, pieces: &dyn Pieces) -> Result<Begun> {
        let writes = pieces.degree().saturating_mul(PIECES_PER_THREAD);
        let cuts = cut(batch, writes);
        let count = cuts.len();
        let out = (0..count).map(|_| Mutex::new(Numbered { records: Vec::new(), documents: 0, length: 0 })).collect();
        let job = Arc::new(NumberJob { pieces: cuts, writes, out });
        pieces.each(Arc::new(LookJob(Arc::clone(&job))), count)?;
        self.number_fresh(&job)?;
        self.counted(&job)?;
        pieces.each(Arc::<NumberJob>::clone(&job), count)?;
        let (mut numbered, mut length) = (0_u64, 0_u64);
        for outcome in &job.out {
            let outcome = lock(outcome)?;
            numbered = numbered.saturating_add(outcome.documents);
            length = length.saturating_add(outcome.length);
        }
        self.count_numbered(numbered, length)?;
        pieces.begin(Arc::new(WriteJob(job)), writes)
    }

    /// Looks for each document of piece `n` of `job`, marking those not
    /// there to be numbered.
    ///
    /// # Errors
    ///
    /// The tree's, and SQLCODE -910 for a piece it has not.
    fn look_piece(&self, job: &NumberJob, n: usize) -> Result<()> {
        let mut documents = lock(job.pieces.get(n).ok_or_else(unmade)?)?;
        for document in documents.iter_mut() {
            if self.tree.get(&document_key(document.doc))?.is_none() {
                document.docno = Some(0);
            }
        }
        Ok(())
    }

    /// Numbers the documents of `job` not there when looked for, in order,
    /// of as many numbers taken from the totals entry at once.
    ///
    /// # Errors
    ///
    /// The tree's, and SQLCODE -910 if a piece's lock is poisoned.
    fn number_fresh(&self, job: &NumberJob) -> Result<()> {
        let mut fresh = 0_u64;
        for piece in &job.pieces {
            fresh = lock(piece)?.iter().filter(|document| document.docno.is_some()).fold(fresh, |n, _| n.saturating_add(1));
        }
        let mut next = self.reserve(fresh)?;
        for piece in &job.pieces {
            for docno in lock(piece)?.iter_mut().filter_map(|document| document.docno.as_mut()) {
                *docno = next;
                next = next.saturating_add(1);
            }
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1568) Counts each document of `job`, its
    /// entry written in key order a leaf at a time (`update_sorted`),
    /// under every row stripe lock, so no writer adds a document between
    /// the look and the write. One there, a writer's or one of an earlier
    /// batch, has the batch's versions added to its count and loses its
    /// number, which goes unused, as a number is never given again. Any
    /// other is written with its number. The pieces then make the records
    /// of those numbered with no lock and no write.
    ///
    /// # Errors
    ///
    /// The tree's; SQLCODE -910 for a document gone since it was looked
    /// for, or a lock poisoned.
    fn counted(&self, job: &NumberJob) -> Result<()> {
        let mut held = job.pieces.iter().map(lock).collect::<Result<Vec<_>>>()?;
        let mut keyed: Vec<(Vec<u8>, usize, usize)> = Vec::new();
        for (p, piece) in held.iter().enumerate() {
            keyed.extend(piece.iter().enumerate().map(|(d, document)| (document_key(document.doc), p, d)));
        }
        keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let keys: Vec<(&[u8], usize)> = keyed.iter().map(|(key, ..)| (key.as_slice(), key.len())).collect();
        let mut change = |n: usize, old: Option<&[u8]>, into: &mut Vec<u8>| {
            let &(_, p, d) = keyed.get(n).ok_or_else(unmade)?;
            let document = held.get_mut(p).and_then(|piece| piece.get_mut(d)).ok_or_else(unmade)?;
            let value = match old.map(DocumentValue::decode).transpose()? {
                Some(found) => {
                    document.docno = None;
                    DocumentValue { count: found.count.saturating_add(document.count), ..found }
                }
                None => DocumentValue { count: document.count, docno: document.docno.ok_or_else(gone)?, length: document.read.length },
            };
            into.extend_from_slice(&value.encode());
            Ok(())
        };
        // Taken in order, as no writer holds more than one.
        let _rows: Vec<_> = self.rows.iter().map(lock_builtin).collect();
        self.tree.update_sorted(&keys, &mut change).map(drop)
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

    /// Puts the second records of `document` in the pieces of `out`, if it
    /// has a number, as one not there when counted has. It is false if it
    /// has none.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if reading the document's runs finds one malformed.
    fn number_one(&self, document: Document, out: &mut [Vec<Vec<u8>>]) -> Result<bool> {
        let Document { doc, read, docno, .. } = document;
        let (Some(docno), length) = (docno, read.length) else { return Ok(false) };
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
        if let Some(LookJob(job)) = job.downcast_ref::<LookJob>() {
            return self.look_piece(job, n);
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
