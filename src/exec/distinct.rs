//! [X3.135-1986 §5.25 GR2, GR5, §5.11 GR7] DISTINCT gives each row the
//! first time it comes. Duplicates are found by the comparison rules, nulls
//! identical.
//!
//! \[DESIGN\] RULES.md D38. The rows seen are held in memory, and each row
//! is given as it comes, while their keys fit the work area. Once they do
//! not, the rest of the rows not among them are partitioned by key and
//! numbered, and each partition's first of each key is kept. A partition
//! that outgrows the work area is partitioned again, and those are merged
//! back by number (`partition.rs`), so the rows come in the order they
//! would in memory.
//! Its work area is then split in two, half for the partitions and the keys
//! each holds, half for the bag of a partition past SPILL.PARTITION_DEPTH,
//! so the two hold no more than one work area. The runs it reads back look
//! for a cancel of its statement (RULES.md D44).

use std::collections::HashSet;

use super::partition::{Partitioner, merge_all, numbered, unnumbered};
use super::work::{Bag, ENTRY_BYTES, Work};
use super::{RowIter, failed};
use crate::db::State;
use crate::error::Result;
use crate::spill::{Records, norm_row};
use crate::storage::Row;
use crate::txn::TxId;

/// The rows of `input`, DISTINCT, for the statement of `tx`. Never inlined
/// into the caller, whose frame is on the stack while its input is made
/// (RULES.md R-CF-6).
#[inline(never)]
pub(super) fn distinct_of(input: RowIter, db: &State, tx: TxId) -> RowIter {
    Box::new(Distinct { input, seen: HashSet::new(), bytes: 0, work: Work::of(db, tx), rest: None })
}

/// A row as DISTINCT knows it.
fn key(row: &Row) -> Vec<u8> {
    norm_row(row)
}

/// DISTINCT, as it is pulled. It holds the keys seen, and their bytes,
/// while they fit `work`, and once they do not, the rows of the
/// partitions, merged.
struct Distinct {
    input: RowIter,
    seen: HashSet<Vec<u8>>,
    bytes: usize,
    work: Work,
    rest: Option<RowIter>,
}

impl Distinct {
    /// The next row not seen before, if there is one. Never inlined into
    /// the iterator, as a row is pulled through every level of a plan on
    /// the stack (RULES.md R-CF-6).
    #[inline(never)]
    fn step(&mut self) -> Option<Result<Row>> {
        loop {
            if let Some(rest) = &mut self.rest {
                return rest.next();
            }
            let row = match self.input.next()? {
                Ok(row) => row,
                Err(e) => return Some(Err(e)),
            };
            let k = key(&row);
            let bytes = k.len().saturating_add(ENTRY_BYTES);
            // Hashed once, so a key seen already is not inserted again.
            if !self.seen.insert(k) {
                continue;
            }
            self.bytes = self.bytes.saturating_add(bytes);
            if self.bytes > self.work.limit() {
                self.rest = Some(self.partitioned().unwrap_or_else(failed));
            }
            return Some(Ok(row));
        }
    }

    /// The rest of the input's rows, DISTINCT and not among those seen,
    /// partitioned by key, numbered, each partition's first of each key
    /// kept, and merged back by number. The work area is split before it
    /// makes its spill area, half of it the bags'.
    fn partitioned(&mut self) -> Result<RowIter> {
        let bags = self.work.split();
        let (mut parts, lobs) = (Partitioner::of(&mut self.work)?, self.work.lobs().clone());
        let input = std::mem::replace(&mut self.input, Box::new(std::iter::empty()));
        for (n, r) in (0_u64..).zip(input) {
            let row = r?;
            let k = key(&row);
            if !self.seen.contains(&k) {
                parts.push(&k, &numbered(n, &row, &lobs))?;
            }
        }
        self.seen = HashSet::new();
        let mut sources = Vec::new();
        for run in parts.into_runs() {
            firsts(run.into_records()?, (0, &mut sources), (&mut self.work, &bags))?;
        }
        Ok(Box::new(merge_all(sources, &mut self.work)?.map(|r| r.map(|(_, row)| row))))
    }
}

/// The first of each key of the numbered rows `partition`, partitioned
/// `depth` times again before, each in a run added to `sources`, in order
/// of number. They are those held while they fit `work`. Of the rest they
/// are those of each partition again, while SPILL.PARTITION_DEPTH allows,
/// or else those a bag of the keys holds first, in a work area of `bags`,
/// which spills.
fn firsts(partition: Records, (depth, sources): (usize, &mut Vec<Records>), (work, bags): (&mut Work, &Work)) -> Result<()> {
    let (mut seen, mut bytes, mut out) = (HashSet::new(), 0_usize, work.run()?);
    let (again, mut parts, mut bag) = (depth < work.depth(), None, None);
    for record in partition {
        let record = record?;
        let k = key(&unnumbered(&record, work.types(), work.lobs())?.1);
        // While the keys fit, one look-up finds a key held or holds it.
        if bytes <= work.limit() {
            let held = k.len().saturating_add(ENTRY_BYTES);
            if seen.insert(k) {
                bytes = bytes.saturating_add(held);
                out.push(&record)?;
            }
            continue;
        }
        if seen.contains(&k) {
            continue;
        }
        if again {
            let parts = match &mut parts {
                Some(parts) => parts,
                None => parts.insert(Partitioner::of(work)?),
            };
            parts.push(&k, &record)?;
        } else if bag.get_or_insert_with(|| Bag::new(bags.another())).add_new(&k)? {
            out.push(&record)?;
        }
    }
    sources.push(out.into_records()?);
    drop(seen);
    for run in parts.map(Partitioner::into_runs).unwrap_or_default() {
        firsts(run.into_records()?, (depth.saturating_add(1), &mut *sources), (&mut *work, bags))?;
    }
    Ok(())
}

impl Iterator for Distinct {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Result<Row>> {
        self.step()
    }
}
