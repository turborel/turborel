//! \[DESIGN\] A full-text index's whole load on many threads, its second
//! sort and its tree's load cut into ranges of their keys (RULES.md D1568).
//! The first records, sorted by document, were numbered in order on the
//! thread filling the index, as one load numbers them (`load.rs`), and
//! their second records sorted by key and loaded on that thread too, which
//! held most of a recovery's rebuild.
//!
//! The thread filling the index now only reads the first records and cuts
//! them into chunks of whole documents, counting the documents, so it
//! knows the number of each chunk's first. The second records of the
//! first chunk are the sample whose keys, each cut to the run of records
//! it changes together with (`beside::group_of`), bound the ranges as a
//! b-tree's fill bounds its own (`db/fill/ranged.rs`). The fill's workers
//! then number the chunks' documents from those numbers, make their
//! second records and put each in its range's sorting, while that thread
//! reads the next chunks (`Pieces::begin`). A sorting that outgrows its
//! share of the work area is written as a run by the worker that filled
//! it. Once all are made, each range is merged and loaded into leaves of
//! its own on any of the workers, and the ranges are joined
//! (`BLinkTree::join`).
//!
//! A second record's bytes are its own whatever thread makes it, and each
//! range is sorted by them, so a term's postings, statistics and stems
//! fall in one range in the order one sort gives. Each range makes the
//! entries one load makes of them, and the tree holds those of one load
//! whatever the bounds, the chunks or the degree.

use std::sync::{Arc, Mutex};

use super::FullTextIndex;
use super::beside::group_of;
use super::keys::Counts;
use super::load::{Merged, Numbered, OF_DOCUMENT, doc_head, number_at_head};
use crate::error::{Code, Result, SqlError};
use crate::index::{Begun, Job, Pieces, RangeJob, bounds_of, range_of};
use crate::spill::{Area, Records, Sorting};
use crate::sync::lock;

/// \[DESIGN\] The ranges for each thread, as a b-tree's fill has
/// (`db/fill/ranged.rs`).
const RANGES_PER_THREAD: usize = 4;

/// \[DESIGN\] The chunks handed to each thread at once. A chunk that runs
/// long leaves the others to even out among the threads, as a batch's
/// pieces do (`beside.rs`).
const CHUNKS_PER_THREAD: usize = 4;

/// \[DESIGN\] The part of the work area the first records of the chunks
/// handed out at once take. Their second records are about three times
/// them, so two hands, one being read while one is made, hold about half
/// the area, and the ranges' sortings the half left. The first chunk alone
/// is one hand, of some 25,000 first records of the 4 MiB floor, and its
/// 70,000 or so second records put each bound of 16 ranges within about a
/// sixtieth of an even share, one over the square root of the keys
/// between two bounds.
const HAND_SHARE: usize = 8;

/// The part of a second record its range is chosen by.
fn cut(record: &[u8]) -> &[u8] {
    group_of(record).unwrap_or(record)
}

/// First records of whole documents, in order, the first document's
/// number `first`.
struct Chunk {
    records: Vec<Vec<u8>>,
    first: u64,
}

/// The first records read in order, cut into chunks at documents, and
/// the documents counted.
struct Chunks {
    records: Records,
    /// The record before, so a version alike is kept with it.
    last: Vec<u8>,
    /// A record read past a chunk, which begins the next.
    next: Option<Vec<u8>>,
    counts: Counts,
}

impl Chunks {
    /// The next chunk, of the whole documents whose first records hold
    /// `bytes` or more, or the rest; none past the last.
    ///
    /// # Errors
    ///
    /// The records'; SQLCODE -916 for a malformed one.
    fn next_chunk(&mut self, bytes: usize) -> Result<Option<Chunk>> {
        let (first, mut records, mut held) = (self.counts.next, Vec::new(), 0_usize);
        while let Some(record) = self.next.take().map(Ok).or_else(|| self.records.next()) {
            let record = record?;
            let (_, kind, rest) = doc_head(&record)?;
            let new = kind == OF_DOCUMENT && record != self.last;
            if new && held >= bytes {
                self.next = Some(record);
                break;
            }
            if new {
                let (length, _) = number_at_head(rest)?;
                self.counts.next = self.counts.next.saturating_add(1);
                self.counts.totals.documents = self.counts.totals.documents.saturating_add(1);
                self.counts.totals.length = self.counts.totals.length.saturating_add(u64::from(length));
            }
            held = held.saturating_add(record.len());
            self.last.clone_from(&record);
            records.push(record);
        }
        Ok((!records.is_empty()).then_some(Chunk { records, first }))
    }

    /// Up to `count` chunks of `bytes` each.
    ///
    /// # Errors
    ///
    /// As `next_chunk`.
    fn hand(&mut self, count: usize, bytes: usize) -> Result<Vec<Mutex<Option<Chunk>>>> {
        let mut hand = Vec::new();
        while hand.len() < count {
            let Some(chunk) = self.next_chunk(bytes)? else { break };
            hand.push(Mutex::new(Some(chunk)));
        }
        Ok(hand)
    }
}

/// \[DESIGN\] The ranges' sortings, their bounds, and the share of the
/// work area past which one is written as a run.
struct Ranges {
    sortings: Vec<Mutex<Sorting>>,
    bounds: Vec<Vec<u8>>,
    area: Area,
}

/// \[DESIGN\] Chunks to number and route, a chunk a piece.
struct Routing {
    chunks: Vec<Mutex<Option<Chunk>>>,
    ranges: Arc<Ranges>,
}

/// The second records of `chunk`, its documents numbered from its first.
///
/// # Errors
///
/// SQLCODE -916 for a malformed record.
fn second_records(chunk: Chunk) -> Result<Vec<Vec<u8>>> {
    let mut numbered = Numbered::from(Box::new(chunk.records.into_iter().map(Ok::<Vec<u8>, SqlError>)), chunk.first);
    std::iter::from_fn(|| numbered.next_records()).flatten().collect()
}

impl FullTextIndex {
    /// The whole load of `by_document` on the threads of `pieces`, the
    /// work area `area` shared among its ranges and its chunks.
    ///
    /// # Errors
    ///
    /// The records', the work area's, the pieces' and the tree's.
    pub(super) fn load_ranged(&self, by_document: Records, area: Area, pieces: &dyn Pieces) -> Result<()> {
        let mut chunks = Chunks { records: by_document, last: Vec::new(), next: None, counts: Counts::default() };
        let hand = area.bytes.checked_div(HAND_SHARE).unwrap_or(area.bytes).max(1);
        let sample = chunks.next_chunk(hand)?.map(second_records).transpose()?.unwrap_or_default();
        let bounds =
            bounds_of(sample.iter().map(|record| cut(record).to_vec()).collect(), pieces.degree().saturating_mul(RANGES_PER_THREAD));
        let count = bounds.len().saturating_add(1);
        let own = Area::new((area.bytes >> 1_u32).checked_div(count).unwrap_or(area.bytes), area.batch);
        let ranges = Arc::new(Ranges { sortings: (0..count).map(|_| Mutex::new(Sorting::default())).collect(), bounds, area: own });
        self.routed(&ranges, sample)?;
        let width = pieces.degree().saturating_mul(CHUNKS_PER_THREAD);
        let mut routing = Begun::done();
        loop {
            // The next chunks are read while the last are made and routed.
            let next = chunks.hand(width, hand.checked_div(width).unwrap_or(hand).max(1));
            routing.end()?;
            let next = next?;
            if next.is_empty() {
                break;
            }
            let made = next.len();
            routing = pieces.begin(Arc::new(Routing { chunks: next, ranges: Arc::clone(&ranges) }), made)?;
        }
        // The ranges are merged a thread's at a time, each in its share.
        let merging = Area::new(area.bytes.checked_div(pieces.degree()).unwrap_or(area.bytes), area.batch);
        let sortings = lock_all(&ranges, merging)?;
        RangeJob::joined(&Arc::new(RangeJob::new(sortings)), pieces, &self.tree)?;
        self.loaded(&chunks.counts)
    }

    /// Puts each of `records` in its range's sorting, writing as a run
    /// each sorting that outgrows its share.
    ///
    /// # Errors
    ///
    /// The spill area's, and SQLCODE -910 if a sorting's lock is poisoned.
    fn routed(&self, ranges: &Ranges, records: Vec<Vec<u8>>) -> Result<()> {
        let mut by_range: Vec<Vec<Vec<u8>>> = (0..ranges.sortings.len()).map(|_| Vec::new()).collect();
        for record in records {
            by_range.get_mut(range_of(&ranges.bounds, cut(&record))).ok_or_else(unbounded)?.push(record);
        }
        for (sorting, held) in ranges.sortings.iter().zip(by_range) {
            if held.is_empty() {
                continue;
            }
            let mut sorting = lock(sorting)?;
            for record in held {
                if sorting.push(record) > ranges.area.bytes {
                    sorting.spill(&self.spill.areas(), ranges.area)?;
                }
            }
        }
        Ok(())
    }

    /// Runs piece `n` of `job`, a chunk numbered and routed, or a range's
    /// sorting sorted, merged and loaded into leaves of its own.
    ///
    /// # Errors
    ///
    /// The work area's and the tree's, and SQLCODE -910 for a job not its
    /// own.
    pub(super) fn ranged_piece(&self, job: &Job, n: usize) -> Result<()> {
        if let Some(routing) = job.downcast_ref::<Routing>() {
            let Some(chunk) = lock(routing.chunks.get(n).ok_or_else(unbounded)?)?.take() else { return Ok(()) };
            return self.routed(&routing.ranges, second_records(chunk)?);
        }
        let ranges = job
            .downcast_ref::<RangeJob<(Sorting, Area)>>()
            .ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a full-text index ran a piece of a job not its own"))?;
        ranges.run(n, |(sorting, area)| self.tree.load_range(&mut Merged::of(self, sorting.sorted(area)?)))
    }
}

/// Every sorting of `ranges` taken, each with the area `merging` it is
/// merged in.
///
/// # Errors
///
/// SQLCODE -910 if a sorting's lock is poisoned.
fn lock_all(ranges: &Ranges, merging: Area) -> Result<Vec<(Sorting, Area)>> {
    ranges.sortings.iter().map(|sorting| Ok((std::mem::take(&mut *lock(sorting)?), merging))).collect()
}

/// The error of a record past every range.
fn unbounded() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a full-text record fell past the ranges of its load")
}
