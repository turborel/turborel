//! \[DESIGN\] A fill of a method whose load is cut at its sort and whose
//! records may be cut into ranges of their keys (RULES.md D1568). A whole
//! load sorted by many runs was merged and loaded on the one thread
//! filling the index, which held most of a recovery's rebuild once the
//! runs were sorted apart.
//!
//! The fill first reads a few entries of parts spread over the table and
//! makes their records. Their keys, cut as the method cuts them
//! (`SortedLoad::cut`), are sorted, and as many evenly spaced among them as
//! the ranges less one bound the ranges. Each run then sorts the records
//! of each range apart, each in its share of the run's work area. The
//! ranges' runs are merged range by range and handed to the method
//! (`SortedLoad::load_ranges`), which loads each on any of the fill's
//! workers and joins them.
//!
//! The bounds change only where one range ends and the next begins. Each
//! range holds every record alike in its cut, and the records of each in
//! the order one merge of them all gives, so the method builds the entries
//! one load builds, whatever the bounds or the degree.

use std::cell::Cell;
use std::sync::Arc;

use super::parts::Parts;
use super::sorted::{Shared, checked, part_records};
use crate::error::Result;
use crate::index::{Cut, SortedLoad, bounds_of, range_of};
use crate::spill::{Area, Records, Sorting, WorkAreas, merged_records};

/// \[DESIGN\] The ranges of a fill for each thread. A range that loads
/// slowly leaves the others its share of a thread to even out among them,
/// so with 4 a thread idles at the end for about a quarter of a range at
/// most, as a full-text batch's pieces do (`fulltext/beside.rs`).
const RANGES_PER_THREAD: usize = 4;

/// \[DESIGN\] The entries read of each part sampled for the bounds. With
/// as many as `SAMPLED_PARTS` parts, about 4,000 keys, the 16 ranges of 4
/// threads are each within about a twentieth of an even share
/// (one over the square root of the keys between two bounds, about 250).
const SAMPLE_PER_PART: usize = 16;

/// \[DESIGN\] The most parts sampled, spread evenly over the table.
const SAMPLED_PARTS: usize = 256;

/// The bounds of the ranges of a fill of `degree` threads, keys cut by
/// `cut` of records `load` makes of a sample of `parts`, each sorted. A
/// record goes in the range after every bound at or before its key.
///
/// # Errors
///
/// The parts' and the records'.
pub(super) fn boundaries(load: &dyn SortedLoad, cut: Cut, parts: &Parts, work: (&WorkAreas, Area), degree: usize) -> Result<Vec<Vec<u8>>> {
    let step = parts.len().div_ceil(SAMPLED_PARTS).max(1);
    let mut keys = Vec::new();
    for n in (0..parts.len()).step_by(step) {
        for entry in parts.entries(n).take(SAMPLE_PER_PART) {
            let (key, row) = entry?;
            let mut out = Vec::new();
            load.records((&key, row), work, &mut out)?;
            keys.extend(out.iter().map(|record| cut(record).to_vec()));
        }
    }
    Ok(bounds_of(keys, degree.saturating_mul(RANGES_PER_THREAD)))
}

/// One run of a ranged fill: the records of each part it takes, each
/// range's sorted apart in its share of the run's area, and the entries it
/// made.
///
/// # Errors
///
/// The work area's. A part's failure is noted in `shared`, and ends the run.
pub(super) fn run_ranged(
    load: &dyn SortedLoad,
    (cut, bounds): (Cut, &[Vec<u8>]),
    (parts, shared): (&Parts, &Shared),
    (areas, share): (&WorkAreas, Area),
) -> Result<(Vec<Records>, u64)> {
    let count = bounds.len().saturating_add(1);
    let own = Area::new(share.bytes.checked_div(count).unwrap_or(share.bytes), share.batch);
    let mut sortings: Vec<Sorting> = (0..count).map(|_| Sorting::default()).collect();
    let made = Cell::new(0_u64);
    for record in part_records(load, (parts, shared), (areas, share), &made) {
        let record = record?;
        let Some(sorting) = sortings.get_mut(range_of(bounds, cut(&record))) else { continue };
        let sorted_bytes = sorting.push(record);
        if sorted_bytes > own.bytes {
            sorting.spill(areas, own)?;
        }
    }
    let ranges = sortings.into_iter().map(|sorting| sorting.sorted_in(share, own)).collect::<Result<Vec<Records>>>()?;
    Ok((ranges, made.get()))
}

/// The ranges of `runs`, each run's ranges in order, merged range by range,
/// each looking first at the stop of `parts`.
///
/// # Errors
///
/// The first record of a run's own.
pub(super) fn merged_ranges(parts: &Arc<Parts>, runs: Vec<Vec<Records>>) -> Result<Vec<Records>> {
    let count = runs.iter().map(Vec::len).max().unwrap_or_default();
    let mut ranges: Vec<Vec<Records>> = (0..count).map(|_| Vec::new()).collect();
    for run in runs {
        for (range, records) in ranges.iter_mut().zip(run) {
            range.push(records);
        }
    }
    ranges.into_iter().map(|range| Ok(checked(parts, merged_records(range)?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1568. The bounds are evenly spaced
    /// among the sorted keys, as many as the ranges less one, none twice,
    /// and a key goes in the range after every bound at or before it.
    #[test]
    fn ranges_are_bounded_evenly_and_a_key_falls_after_its_bounds() {
        let keys: Vec<Vec<u8>> = (0..100_u8).rev().map(|n| vec![n]).collect();
        assert_eq!(bounds_of(keys, 4), vec![vec![25], vec![50], vec![75]]);
        assert_eq!(bounds_of(vec![vec![7]; 40], 4), vec![vec![7]], "keys alike bound once");
        assert_eq!(bounds_of(Vec::new(), 4), Vec::<Vec<u8>>::new(), "no sample, one range");
        let bounds = [vec![25], vec![50], vec![75]];
        assert_eq!(range_of(&bounds, &[3]), 0);
        assert_eq!(range_of(&bounds, &[25]), 1, "at a bound, after it");
        assert_eq!(range_of(&bounds, &[74]), 2);
        assert_eq!(range_of(&bounds, &[200]), 3);
    }
}
