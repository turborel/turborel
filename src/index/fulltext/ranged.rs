//! \[DESIGN\] A full-text index's whole load on many threads, its second
//! sort and its tree's load cut into ranges of their keys (RULES.md D1568).
//! The first records, sorted by document, are numbered in order on the
//! thread filling the index, as one load numbers them (`load.rs`). Their
//! second records were then sorted by key and loaded on that thread too,
//! which held most of a recovery's rebuild.
//!
//! The first records the numbering makes are held as a sample, and their
//! keys, each cut to the run of records it changes together with
//! (`beside::group_of`), bound the ranges as a b-tree's fill bounds its
//! own (`db/fill/ranged.rs`). Each record then goes to its range's
//! sorting. Once the records held fill the work area, the fill's workers
//! sort each range's and write them as a run, a range a piece. Once all
//! are numbered, each range is merged and loaded into leaves of its own on
//! any of the workers, and the ranges are joined (`BLinkTree::join`).
//!
//! A term's postings, statistics and stems fall in one range, in the
//! order one sort gives, so each range makes the entries one load makes of
//! them, and the tree holds those of one load whatever the bounds or the
//! degree.

use std::sync::{Arc, Mutex};

use super::FullTextIndex;
use super::beside::group_of;
use super::load::{Merged, Numbered};
use crate::error::{Code, Result, SqlError};
use crate::index::{Job, Pieces, RangeJob, bounds_of, range_of};
use crate::spill::{Area, Records, Sorting};
use crate::sync::lock;

/// \[DESIGN\] The ranges for each thread, as a b-tree's fill has
/// (`db/fill/ranged.rs`).
const RANGES_PER_THREAD: usize = 4;

/// \[DESIGN\] The second records held as the sample bounding the ranges.
/// With 16 ranges, about 4,000 keys between two bounds put each within
/// about a sixtieth of an even share, one over the square root of them.
const SAMPLE: usize = 65_536;

/// The part of a second record its range is chosen by.
fn cut(record: &[u8]) -> &[u8] {
    group_of(record).unwrap_or(record)
}

/// \[DESIGN\] The sortings of the ranges, each written as a run by a piece,
/// in its share `area` of the work area.
struct Spilling {
    sortings: Vec<Mutex<Sorting>>,
    area: Area,
}

impl FullTextIndex {
    /// The whole load of `by_document` on the threads of `pieces`, the
    /// work area `area` shared among its ranges.
    ///
    /// # Errors
    ///
    /// The records', the work area's, the pieces' and the tree's.
    pub(super) fn load_ranged(&self, by_document: Records, area: Area, pieces: &dyn Pieces) -> Result<()> {
        let mut numbered = Numbered::of(by_document);
        let mut keyed = std::iter::from_fn(|| numbered.next_records()).flatten();
        let sample = keyed.by_ref().take(SAMPLE).collect::<Result<Vec<Vec<u8>>>>()?;
        let bounds =
            bounds_of(sample.iter().map(|record| cut(record).to_vec()).collect(), pieces.degree().saturating_mul(RANGES_PER_THREAD));
        let count = bounds.len().saturating_add(1);
        let own = Area::new(area.bytes.checked_div(count).unwrap_or(area.bytes), area.batch);
        let spilling = Arc::new(Spilling { sortings: (0..count).map(|_| Mutex::new(Sorting::default())).collect(), area: own });
        let mut held = 0_usize;
        for record in sample.into_iter().map(Ok).chain(keyed) {
            let record = record?;
            let grown = {
                let mut sorting = lock(spilling.sortings.get(range_of(&bounds, cut(&record))).ok_or_else(unbounded)?)?;
                let before = sorting.bytes();
                sorting.push(record).saturating_sub(before)
            };
            held = held.saturating_add(grown);
            if held > area.bytes {
                pieces.each(Arc::<Spilling>::clone(&spilling), count)?;
                held = 0;
            }
        }
        let sortings = lock_all(&spilling)?;
        RangeJob::joined(&Arc::new(RangeJob::new(sortings)), pieces, &self.tree)?;
        self.loaded(&numbered.counts)
    }

    /// Runs piece `n` of `job`, a range's sorting written as a run, or
    /// sorted, merged and loaded into leaves of its own.
    ///
    /// # Errors
    ///
    /// The work area's and the tree's, and SQLCODE -910 for a job not its
    /// own.
    pub(super) fn ranged_piece(&self, job: &Job, n: usize) -> Result<()> {
        if let Some(spilling) = job.downcast_ref::<Spilling>() {
            let areas = self.spill.areas();
            return lock(spilling.sortings.get(n).ok_or_else(unbounded)?)?.spill(&areas, spilling.area);
        }
        let ranges = job
            .downcast_ref::<RangeJob<(Sorting, Area)>>()
            .ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a full-text index ran a piece of a job not its own"))?;
        ranges.run(n, |(sorting, area)| self.tree.load_range(&mut Merged::of(self, sorting.sorted(area)?)))
    }
}

/// Every sorting of `spilling` taken, each with its area.
///
/// # Errors
///
/// SQLCODE -910 if a sorting's lock is poisoned.
fn lock_all(spilling: &Spilling) -> Result<Vec<(Sorting, Area)>> {
    spilling.sortings.iter().map(|sorting| Ok((std::mem::take(&mut *lock(sorting)?), spilling.area))).collect()
}

/// The error of a record past every range.
fn unbounded() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a full-text record fell past the ranges of its load")
}
