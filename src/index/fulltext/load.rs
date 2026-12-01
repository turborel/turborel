//! \[DESIGN\] A full-text index built whole (RULES.md D86, D31). Each
//! entry's document is read once, and the tree is loaded in key order
//! (`BLinkTree::load`), as inserting each entry in that order would leave
//! it, its blocks full. Two sorts in spill areas (`spill::sorted_records`)
//! do it, so no more of the index is held than an area's bytes.
//!
//! The first sorts records by document, its row and hash, each one of
//!
//! * the document's, followed by 0 and its length in four bytes, one for
//!   each version, so those alike are adjacent and counted;
//! * a chunk of a term's places past its block, followed by 1, the term,
//!   its end, the chunk's number and its bytes;
//! * a term's posting, followed by 2, the term, its end, its stem, its
//!   end, its frequency in four bytes, and then 1 and its places if they
//!   follow, or 0 if they are past its block.
//!
//! The stem is made with the record, by the thread reading the document,
//! so the thread loading the tree stems nothing (RULES.md D1528).
//!
//! Read in order, versions alike are kept once, and each document is
//! numbered by its row as it comes, a row's documents in their hashes'
//! order from sequence 0, as writers adding them in that order number
//! them (`numbers.rs`, RULES.md D1577). Each
//! record then makes records of the tree's own keys, which the second sort
//! orders. A document makes its document, hashed and number entries. A
//! chunk makes its entry with its bytes' length at the end in four bytes.
//! A posting makes its posting key with what it holds, and its statistic
//! and stem keys with the document's number, the statistic's with the
//! frequency too. The postings of a term then come in order, packed into
//! full blocks as they pass (`block::Builder`). The statistics and stems
//! of a term are counted. The totals' key sorts first, before they are
//! known, so it is written once the tree is loaded.
//!
//! An index filled beside writers numbers its documents and writes their
//! records of the same kinds in pieces on the fill's workers (`beside.rs`).

use std::iter::Peekable;

use super::FullTextIndex;
use super::block::{Builder, Places, Posting, encode};
use super::document::single;
use super::keys::{
    COUNTS_KEY, Counts, DOCNO_BYTES, DOCUMENT, DOCUMENT_KEY, Doc, DocNo, DocumentValue, HASH_BYTES, HASHED, NUMBER, OVERFLOW, POSTING,
    STATISTIC, STEM, TermStatistics, block_key, corrupt, count_value, document_key, hashed_key, number_key, number_value, overflow_key,
    statistic_key, stem_key,
};
use super::numbers::{docno_bytes, docno_from, numbered, sequence_of};
use super::postings::{Event, read};
use crate::engine::tree::Update;
use crate::error::Result;
use crate::index::{Job, Key, LoadKind, Pieces, SortedLoad};
use crate::spill::{Area, Records, WorkAreas, sorted_records};
use crate::storage::RowId;

/// Bytes of a length or frequency in a record.
pub(super) const FOUR: usize = 4;
/// Bytes of a document's row and hash at a first record's head.
pub(super) const DOC_BYTES: usize = 8 + HASH_BYTES;
/// What a first record holds after its document.
pub(super) const OF_DOCUMENT: u8 = 0;
const OF_CHUNK: u8 = 1;
const OF_POSTING: u8 = 2;
/// The flag of a posting record whose places follow.
const INLINE: u8 = 1;

/// The four bytes at the end of `record`, big-endian, and the rest.
pub(super) fn number_at_end(record: &[u8]) -> Result<(&[u8], u32)> {
    let (rest, number) = record.split_at_checked(record.len().checked_sub(FOUR).ok_or_else(corrupt)?).ok_or_else(corrupt)?;
    Ok((rest, u32::from_be_bytes(number.try_into().map_err(|_| corrupt())?)))
}

/// The four bytes at the head of `bytes`, big-endian, and the rest.
pub(super) fn number_at_head(bytes: &[u8]) -> Result<(u32, &[u8])> {
    let (number, rest) = bytes.split_at_checked(FOUR).ok_or_else(corrupt)?;
    Ok((u32::from_be_bytes(number.try_into().map_err(|_| corrupt())?), rest))
}

/// The term at the head of `bytes`, up to its end, and what follows it.
pub(super) fn term_at(bytes: &[u8]) -> Result<(&[u8], &[u8])> {
    let end = bytes.iter().position(|&b| b == 0).ok_or_else(corrupt)?;
    let (term, rest) = bytes.split_at_checked(end).ok_or_else(corrupt)?;
    Ok((term, rest.get(1..).unwrap_or_default()))
}

/// A first record of `doc`: its row and hash, then `kind`.
fn doc_record(doc: Doc, kind: u8) -> Vec<u8> {
    let mut record = doc.row.to_be_bytes().to_vec();
    record.extend_from_slice(&doc.hash);
    record.push(kind);
    record
}

impl FullTextIndex {
    /// The first record of one event of `doc`'s runs. A posting's holds
    /// its term's stem, the one its runs give or else `stem_of`'s.
    ///
    /// # Errors
    ///
    /// The runs'; `stem_of`'s.
    pub(super) fn event_record(&self, doc: Doc, event: Result<Event>) -> Result<Vec<u8>> {
        Ok(match event? {
            Event::Overflow(term, chunk, bytes) => {
                let mut record = doc_record(doc, OF_CHUNK);
                record.extend_from_slice(&term);
                record.push(0);
                record.extend_from_slice(&chunk.to_be_bytes());
                record.extend_from_slice(&bytes);
                record
            }
            Event::End(term, frequency, inline, stem) => {
                let stem = stem.map_or_else(|| self.stem_of(&term), Ok)?;
                let mut record = doc_record(doc, OF_POSTING);
                record.extend_from_slice(&term);
                record.push(0);
                record.extend_from_slice(&stem);
                record.push(0);
                record.extend_from_slice(&frequency.to_be_bytes());
                record.push(u8::from(inline.is_some()));
                record.extend_from_slice(&inline.unwrap_or_default());
                record
            }
        })
    }

    /// The first records of `entry`, as its document's runs are read. The
    /// document's comes first, then its runs'. A null document has none.
    /// Its places are sorted in an area of `work`.
    fn first_records<'a>(&'a self, entry: (&Key, RowId), work: (&WorkAreas, Area)) -> impl Iterator<Item = Result<Vec<u8>>> + 'a {
        let (key, row) = entry;
        let made = single(key).and_then(|value| {
            self.note_language_in_memory(value)?;
            read(value, &self.reading, self.most_term, work)
        });
        let (head, runs) = match made {
            Ok(Some(read)) => {
                let doc = Doc { row, hash: read.hash };
                let mut document = doc_record(doc, OF_DOCUMENT);
                document.extend_from_slice(&read.length.to_be_bytes());
                (Some(Ok(document)), Some((doc, self.runs(read))))
            }
            Ok(None) => (None, None),
            Err(e) => (Some(Err(e)), None),
        };
        let runs = runs.into_iter().flat_map(move |(doc, runs)| runs.map(move |event| self.event_record(doc, event)));
        head.into_iter().chain(runs)
    }
}

/// \[DESIGN\] (RULES.md D1521) Its whole load cut at the first sort. Each
/// entry's first records are made by any thread, its places sorted in an
/// area of its own, and the numbering, the second sort and the tree's load
/// follow from them in order.
impl SortedLoad for FullTextIndex {
    fn records(&self, (key, row): (&Key, RowId), work: (&WorkAreas, Area), out: &mut Vec<Vec<u8>>) -> Result<()> {
        for record in self.first_records((key, row), work) {
            out.push(record?);
        }
        Ok(())
    }

    /// The first records are numbered and sorted again by key. The tree is
    /// then loaded from them, and the totals are written.
    fn load_sorted(&self, by_document: Records, _kind: LoadKind, (areas, area): (&WorkAreas, Area)) -> Result<()> {
        let mut numbered = Numbered::of(by_document);
        let mut keyed = std::iter::from_fn(|| numbered.next_records()).flatten();
        let by_key = sorted_records(areas, area, &mut keyed)?;
        let mut merged = Merged::of(self, by_key);
        self.tree.load(&mut merged)?;
        self.loaded(&numbered.counts)
    }

    /// On many threads the second sort and the tree's load are cut into
    /// ranges of the keys (`ranged.rs`, RULES.md D1568).
    fn load_sorted_on(&self, by_document: Records, kind: LoadKind, work: (&WorkAreas, Area), pieces: &dyn Pieces) -> Result<()> {
        if pieces.degree() <= 1 {
            return self.load_sorted(by_document, kind, work);
        }
        self.load_ranged(by_document, work.1, pieces)
    }

    fn piece(&self, job: &Job, n: usize) -> Result<()> {
        self.ranged_piece(job, n)
    }
}

impl FullTextIndex {
    /// Writes what a whole load leaves past its tree, the languages noted
    /// and `counts`, the totals, if any document was loaded.
    ///
    /// # Errors
    ///
    /// The tree's.
    pub(super) fn loaded(&self, counts: &Counts) -> Result<()> {
        self.write_languages()?;
        if counts.totals.documents == 0 {
            return Ok(());
        }
        self.tree.update(&COUNTS_KEY, |_| Ok(Update::Put(counts.encode())))
    }
}

/// The document of first record `record`, its kind and what follows.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed.
pub(super) fn doc_head(record: &[u8]) -> Result<(Doc, u8, &[u8])> {
    let (head, rest) = record.split_at_checked(DOC_BYTES).ok_or_else(corrupt)?;
    let (row, hash) = head.split_at_checked(8).ok_or_else(corrupt)?;
    let doc = Doc { row: RowId::from_be_bytes(row.try_into().map_err(|_| corrupt())?), hash: hash.try_into().map_err(|_| corrupt())? };
    let (&kind, rest) = rest.split_first().ok_or_else(corrupt)?;
    Ok((doc, kind, rest))
}

/// The second records of a first record of a term in document `docno`,
/// of `kind`, a chunk's or a posting's, and `rest` after its kind. A chunk
/// makes its entry with its bytes' length at the end. A posting makes its
/// posting key with what it holds, and its statistic and stem keys with
/// the document's number, the statistic's with the frequency too.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed.
pub(super) fn term_records(kind: u8, rest: &[u8], docno: DocNo) -> Result<Vec<Vec<u8>>> {
    let (term, rest) = term_at(rest)?;
    if kind == OF_CHUNK {
        let (chunk, bytes) = rest.split_at_checked(2).ok_or_else(corrupt)?;
        let mut out = overflow_key(term, docno, u16::from_be_bytes(chunk.try_into().map_err(|_| corrupt())?));
        out.extend_from_slice(bytes);
        out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_be_bytes());
        return Ok(vec![out]);
    }
    let (stem, rest) = term_at(rest)?;
    let mut posting = block_key(term, docno);
    posting.extend_from_slice(rest);
    let mut statistic = statistic_key(term);
    statistic.extend_from_slice(&docno_bytes(docno));
    statistic.extend_from_slice(rest.get(..FOUR).ok_or_else(corrupt)?);
    let mut stemmed = stem_key(stem, term);
    stemmed.extend_from_slice(&docno_bytes(docno));
    Ok(vec![posting, statistic, stemmed])
}

/// The first records read in order, versions alike kept once and each
/// document numbered, making the second's.
pub(super) struct Numbered {
    records: Peekable<Records>,
    /// The record before, so one alike is passed over.
    last: Vec<u8>,
    /// The document being read, and its number.
    doc: Option<(Doc, DocNo)>,
    /// The totals.
    pub(super) counts: Counts,
}

impl Numbered {
    /// The numbering of `by_document`, the first records in order.
    pub(super) fn of(by_document: Records) -> Numbered {
        Numbered::from(by_document, 0)
    }

    /// The numbering of `by_document`, its first document numbered `next`.
    pub(super) fn from(by_document: Records, next: u64) -> Numbered {
        let counts = Counts { next, ..Counts::default() };
        Numbered { records: by_document.peekable(), last: Vec::new(), doc: None, counts }
    }

    /// The second records of the next first record, none past the last.
    pub(super) fn next_records(&mut self) -> Option<Vec<Result<Vec<u8>>>> {
        loop {
            let record = match self.records.next()? {
                Ok(record) => record,
                Err(e) => return Some(vec![Err(e)]),
            };
            if record == self.last {
                continue;
            }
            let made = self.made(&record);
            self.last = record;
            return Some(made.unwrap_or_else(|e| vec![Err(e)]));
        }
    }

    /// The second records of first record `record`.
    fn made(&mut self, record: &[u8]) -> Result<Vec<Result<Vec<u8>>>> {
        let (doc, kind, rest) = doc_head(record)?;
        if kind == OF_DOCUMENT {
            return self.document(doc, record, rest);
        }
        let Some((_, docno)) = self.doc.filter(|(at, _)| *at == doc) else { return Err(corrupt()) };
        Ok(term_records(kind, rest, docno)?.into_iter().map(Ok).collect())
    }

    /// The second records of a document of `doc` whose first record is
    /// `record`, holding its length in `rest`. Its versions are counted, and
    /// it is numbered, or refused past what the index numbers (`numbered`).
    fn document(&mut self, doc: Doc, record: &[u8], rest: &[u8]) -> Result<Vec<Result<Vec<u8>>>> {
        let mut count = 1_u32;
        while self.records.next_if(|next| next.as_ref().is_ok_and(|n| n.as_slice() == record)).is_some() {
            count = count.saturating_add(1);
        }
        let (length, _) = number_at_head(rest)?;
        let docno = match self.doc {
            Some((before, number)) if before.row == doc.row => numbered(doc.row, sequence_of(number).saturating_add(1))?,
            Some(_) | None => numbered(doc.row, 0)?,
        };
        self.counts.totals.documents = self.counts.totals.documents.saturating_add(1);
        self.counts.totals.length = self.counts.totals.length.saturating_add(u64::from(length));
        self.doc = Some((doc, docno));
        let mut document = document_key(doc);
        document.extend_from_slice(&DocumentValue { count, docno, length }.encode());
        let mut number = number_key(docno);
        number.extend_from_slice(&number_value(doc, length));
        Ok(vec![Ok(document), Ok(hashed_key(doc)), Ok(number)])
    }
}

/// The tree's entries of the second records, postings packed into
/// blocks, statistics and stems counted.
pub(super) struct Merged<'a> {
    index: &'a FullTextIndex,
    records: Records,
    /// A record read past a block it did not fit, to be read again.
    back: Option<Vec<u8>>,
}

/// The posting a second posting record holds after its tag, as its term
/// and the posting.
pub(super) fn posting_of(record: &[u8]) -> Result<(&[u8], Posting)> {
    let (term, rest) = term_at(record.get(1..).unwrap_or_default())?;
    let (docno, rest) = rest.split_at_checked(DOCNO_BYTES).ok_or_else(corrupt)?;
    let (frequency, rest) = number_at_head(rest)?;
    let (&flag, places) = rest.split_first().ok_or_else(corrupt)?;
    let places = if flag == INLINE { Places::Inline(places.to_vec()) } else { Places::Overflow };
    Ok((term, Posting { docno: docno_from(docno)?, frequency, places }))
}

impl Merged<'_> {
    /// The entries of `index`'s second records `records`, in order.
    pub(super) fn of(index: &FullTextIndex, records: Records) -> Merged<'_> {
        Merged { index, records, back: None }
    }

    /// The next record, the one given back or else the sort's.
    fn pull(&mut self) -> Option<Result<Vec<u8>>> {
        self.back.take().map(Ok).or_else(|| self.records.next())
    }

    /// The records after `first` whose first `prefix` bytes are its, taken.
    /// The first other is given back.
    fn alike(&mut self, first: &[u8], prefix: usize) -> Result<Vec<Vec<u8>>> {
        let head = first.get(..prefix).unwrap_or(first);
        let mut out = Vec::new();
        while let Some(next) = self.pull() {
            let next = next?;
            if next.get(..prefix) != Some(head) {
                self.back = Some(next);
                break;
            }
            out.push(next);
        }
        Ok(out)
    }

    /// The entry of the records beginning with `first`.
    fn entry(&mut self, first: Vec<u8>) -> Result<(Vec<u8>, Vec<u8>)> {
        let split = |at: usize| first.split_at_checked(at).map(|(k, v)| (k.to_vec(), v.to_vec())).ok_or_else(corrupt);
        match first.first().copied() {
            Some(DOCUMENT) => split(DOCUMENT_KEY),
            Some(HASHED) => Ok((first, Vec::new())),
            Some(NUMBER) => split(1_usize.saturating_add(DOCNO_BYTES)),
            Some(POSTING) => self.block(&first),
            Some(OVERFLOW) => {
                let (rest, length) = number_at_end(&first)?;
                let at = rest.len().checked_sub(usize::try_from(length).map_err(|_| corrupt())?).ok_or_else(corrupt)?;
                let (key, value) = rest.split_at_checked(at).ok_or_else(corrupt)?;
                Ok((key.to_vec(), value.to_vec()))
            }
            Some(STATISTIC) => self.statistic(&first),
            Some(STEM) => {
                let key = first.len().checked_sub(DOCNO_BYTES).ok_or_else(corrupt)?;
                let documents = self.alike(&first, key)?.len();
                let count = u64::try_from(documents).unwrap_or(u64::MAX).saturating_add(1);
                Ok((first.get(..key).unwrap_or_default().to_vec(), count_value(count)))
            }
            Some(_) | None => Err(corrupt()),
        }
    }

    /// A full block of the postings of one term beginning with `first`'s.
    fn block(&mut self, first: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        let (term, posting) = posting_of(first)?;
        let room = self.index.room(term);
        let mut builder = Builder::new(posting.docno);
        if builder.add(posting, room).is_some() {
            return Err(corrupt());
        }
        while let Some(next) = self.pull() {
            let next = next?;
            let fitted = match next.first() {
                Some(&POSTING) => {
                    let (next_term, next_posting) = posting_of(&next)?;
                    next_term == term && builder.add(next_posting, room).is_none()
                }
                Some(_) | None => false,
            };
            if !fitted {
                self.back = Some(next);
                break;
            }
        }
        Ok((block_key(term, builder.first()), encode(builder.first(), &builder.postings)))
    }

    /// A term's statistics, its documents and the most of their
    /// frequencies.
    fn statistic(&mut self, first: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        let key = first.len().checked_sub(DOCNO_BYTES.saturating_add(FOUR)).ok_or_else(corrupt)?;
        let mut stats = TermStatistics { documents: 1, most: number_at_end(first)?.1 };
        for next in self.alike(first, key)? {
            stats.documents = stats.documents.saturating_add(1);
            stats.most = stats.most.max(number_at_end(&next)?.1);
        }
        Ok((first.get(..key).unwrap_or_default().to_vec(), stats.encode()))
    }
}

impl Iterator for Merged<'_> {
    type Item = Result<(Vec<u8>, Vec<u8>)>;

    fn next(&mut self) -> Option<Result<(Vec<u8>, Vec<u8>)>> {
        Some(self.pull()?.and_then(|first| self.entry(first)))
    }
}
