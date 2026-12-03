//! \[DESIGN\] Byte records sorted bytewise, in a work area (RULES.md D38).
//! Records are held in memory up to the area's bytes and sorted there.
//! Past that, each area's worth is sorted and written as a run of a spill
//! area. The runs are merged, as many at once as the area reads, in passes
//! until one is left. It serves a plug-in's work that outgrows memory, such
//! as an index loaded whole (`Index::load`). The executor's sort orders
//! rows by SQL instead (`exec/sort.rs`).

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{Area, Records, SpillArea, SpillRun, WorkAreas};
use crate::error::Result;

/// The bytes a record held in memory takes beyond its own, which is its
/// vector.
const RECORD_BYTES: usize = 24;

/// `records`, sorted bytewise, in an area of `areas` as `area` asks. The
/// area is made only if they outgrow its bytes.
///
/// # Errors
///
/// The records' own, and the spill area's, which include SQLCODE -918 if
/// the budget cannot grant it.
pub fn sorted_records(areas: &WorkAreas, area: Area, records: &mut dyn Iterator<Item = Result<Vec<u8>>>) -> Result<Records> {
    let mut sorting = Sorting::default();
    for record in records {
        let sorted_bytes = sorting.push(record?);
        if sorted_bytes > area.bytes {
            sorting.spill(areas, area)?;
        }
    }
    sorting.sorted(area)
}

/// \[DESIGN\] (RULES.md D38, D1568) Records being sorted bytewise, those
/// held in memory and the sorted runs written of them, which a caller
/// writes when they outgrow its area. A load cuts its records by ranges of
/// their keys so, a sorting for each, and writes each one's on any thread.
#[derive(Default)]
pub struct Sorting {
    held: Vec<Vec<u8>>,
    bytes: usize,
    runs: Vec<Box<dyn SpillRun>>,
    spill: Option<Box<dyn SpillArea>>,
}

impl Sorting {
    /// Holds `record`, giving the bytes now held.
    pub fn push(&mut self, record: Vec<u8>) -> usize {
        self.bytes = self.bytes.saturating_add(record.len()).saturating_add(RECORD_BYTES);
        self.held.push(record);
        self.bytes
    }

    /// The bytes held in memory.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Writes the records held, sorted, as a run of its spill area, made
    /// in `areas` as `area` asks the first time.
    ///
    /// # Errors
    ///
    /// The spill area's, which include SQLCODE -918 if the budget cannot
    /// grant it.
    pub fn spill(&mut self, areas: &WorkAreas, area: Area) -> Result<()> {
        if self.held.is_empty() {
            return Ok(());
        }
        let made = match self.spill.take() {
            Some(made) => made,
            None => areas.area(area)?,
        };
        let run = written(&*made, std::mem::take(&mut self.held));
        self.spill = Some(made);
        self.bytes = 0;
        self.runs.push(run?);
        Ok(())
    }

    /// Every record pushed, sorted, the runs merged as many at once as
    /// `area` reads, in passes until one is left.
    ///
    /// # Errors
    ///
    /// The spill area's.
    pub fn sorted(self, area: Area) -> Result<Records> {
        self.sorted_in(area, area)
    }

    /// As `sorted`, the runs merged in passes as many at once as `area`
    /// reads until no more are left than `open` reads, which the merge
    /// given then reads. A sorting of many kept apart, as a fill's ranges
    /// are, merges each in the whole area while the merges given are left
    /// open together in their shares of it.
    ///
    /// # Errors
    ///
    /// The spill area's.
    pub fn sorted_in(self, area: Area, open: Area) -> Result<Records> {
        let Sorting { mut held, mut runs, spill, .. } = self;
        let Some(spill) = spill else {
            held.sort();
            return Ok(Box::new(held.into_iter().map(Ok)));
        };
        if !held.is_empty() {
            runs.push(written(&*spill, held)?);
        }
        // Each run read or written holds a batch, and as much again of its
        // records. So the area reads as many runs at once as it holds two
        // batches.
        let width = area.bytes.checked_div(area.batch.saturating_mul(2)).unwrap_or_default().max(2);
        let last = open.bytes.checked_div(open.batch.saturating_mul(2)).unwrap_or_default().max(2);
        while runs.len() > last.min(width) {
            let (mut merged, mut rest) = (Vec::new(), runs.into_iter());
            loop {
                let group: Vec<Box<dyn SpillRun>> = rest.by_ref().take(width).collect();
                if group.is_empty() {
                    break;
                }
                let mut run = spill.run()?;
                for record in merge(group, None)? {
                    run.push(&record?)?;
                }
                merged.push(run);
            }
            runs = merged;
        }
        Ok(Box::new(merge(runs, Some(spill))?))
    }
}

/// \[DESIGN\] (RULES.md D1522) The records of `runs`, each sorted
/// bytewise, merged into one order, a tie taken from the earlier run. A
/// parallel fill of an index merges the runs its workers sorted so
/// (`db/fill.rs`).
///
/// # Errors
///
/// The first record of a run's own.
pub fn merged_records(runs: Vec<Records>) -> Result<Records> {
    let mut merge = Merge { sources: runs, heads: BinaryHeap::new(), _spill: None };
    for source in 0..merge.sources.len() {
        merge.refill(source)?;
    }
    Ok(Box::new(merge))
}

/// `records`, sorted, written as a run of `spill`.
fn written(spill: &dyn SpillArea, mut records: Vec<Vec<u8>>) -> Result<Box<dyn SpillRun>> {
    records.sort();
    let mut run = spill.run()?;
    for record in &records {
        run.push(record)?;
    }
    Ok(run)
}

/// The records of sorted `runs`, merged in order, each run freed as it is
/// read. `spill`, the area they are in, is kept until the merge is done.
fn merge(runs: Vec<Box<dyn SpillRun>>, spill: Option<Box<dyn SpillArea>>) -> Result<Merge> {
    let mut sources = Vec::new();
    for run in runs {
        sources.push(run.into_records()?);
    }
    let mut merge = Merge { sources, heads: BinaryHeap::new(), _spill: spill };
    for source in 0..merge.sources.len() {
        merge.refill(source)?;
    }
    Ok(merge)
}

/// Runs being merged. Each one's next record is in the heap, the least
/// first, of the earliest run among equal ones.
struct Merge {
    sources: Vec<Records>,
    heads: BinaryHeap<Reverse<(Vec<u8>, usize)>>,
    _spill: Option<Box<dyn SpillArea>>,
}

impl Merge {
    /// Puts the next record of `source`, if any, in the heap.
    fn refill(&mut self, source: usize) -> Result<()> {
        let Some(next) = self.sources.get_mut(source).and_then(Iterator::next) else { return Ok(()) };
        self.heads.push(Reverse((next?, source)));
        Ok(())
    }
}

impl Iterator for Merge {
    type Item = Result<Vec<u8>>;

    fn next(&mut self) -> Option<Result<Vec<u8>>> {
        let Reverse((record, source)) = self.heads.pop()?;
        Some(self.refill(source).map(|()| record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spill::testing::{Held, areas};

    /// Records that do not sort as given, a few hundred, with ties.
    fn shuffled() -> Vec<Vec<u8>> {
        (0..600_u32).map(|n| (n.wrapping_mul(7919) % 450).to_be_bytes().to_vec()).collect()
    }

    fn sorted(area: Area, spill: Option<std::sync::Arc<dyn crate::spill::Spill>>) -> Result<Vec<Vec<u8>>> {
        let areas = areas(spill, 1 << 20);
        sorted_records(&areas, area, &mut shuffled().into_iter().map(Ok))?.collect()
    }

    /// Verifies: [DESIGN] RULES.md D38. Records that fit the area are sorted
    /// in memory. More are sorted in runs and merged, in several passes when
    /// the area reads fewer runs than there are. Either way they sort
    /// bytewise, ties kept. A spill area that fails, or records that do,
    /// fail the sort.
    #[test]
    fn records_sort_in_memory_or_in_runs() {
        let mut expected = shuffled();
        expected.sort();
        assert_eq!(sorted(Area::new(1 << 20, 4096), None).unwrap(), expected, "in memory");
        let held = || -> Option<std::sync::Arc<dyn crate::spill::Spill>> { Some(std::sync::Arc::new(Held { broken: false })) };
        assert_eq!(sorted(Area::new(512, 64), held()).unwrap(), expected, "runs of a few, merged four at a time");
        assert_eq!(sorted(Area::new(512, 1024), held()).unwrap(), expected, "two at a time");
        let broken: Option<std::sync::Arc<dyn crate::spill::Spill>> = Some(std::sync::Arc::new(Held { broken: true }));
        assert!(sorted(Area::new(512, 64), broken).is_err());
        let areas = areas(None, 1 << 20);
        let mut failing = [Ok(vec![1]), Err(crate::error::SqlError::new(crate::error::Code::Io, "no"))].into_iter();
        assert!(sorted_records(&areas, Area::new(1 << 20, 4096), &mut failing).is_err());
    }

    /// Verifies: [DESIGN] RULES.md D1568. Runs merged in passes in one
    /// area and left open in a narrower one sort as one area sorts them.
    #[test]
    fn runs_merged_wide_and_left_open_narrow_sort_alike() {
        let mut expected = shuffled();
        expected.sort();
        let areas = areas(Some(std::sync::Arc::new(Held { broken: false })), 1 << 20);
        let (mut sorting, small) = (Sorting::default(), Area::new(512, 64));
        for record in shuffled() {
            let sorted_bytes = sorting.push(record);
            if sorted_bytes > small.bytes {
                sorting.spill(&areas, small).unwrap();
            }
        }
        let got: Vec<Vec<u8>> = sorting.sorted_in(small, Area::new(512, 1024)).unwrap().collect::<Result<_>>().unwrap();
        assert_eq!(got, expected);
    }
}
