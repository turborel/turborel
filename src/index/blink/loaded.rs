//! \[DESIGN\] A B-link index loaded from its sorted records (RULES.md D1521).
//! Each record is the tree's key of an entry, then the value of one version
//! with the hint the table noted as it read the row. No key is a prefix of
//! another (`engine/key.rs`), so the hints change no key's order. Read in
//! order, the records alike, of versions of one row under one key, make one
//! entry counting them.
//!
//! An empty index is loaded from them in order (`BLinkTree::load`), or from
//! ranges of them each on a thread of its own, joined after (RULES.md
//! D1568). One that
//! writers change meanwhile takes them as a run of sorted inserts, so many
//! at a time as a batch of the work area holds, each leaf locked once for
//! the run it covers (`BLinkTree::update_sorted`, RULES.md D1235). Each adds
//! its count to what the writers left, so none of theirs is lost.

use std::iter::Peekable;
use std::sync::Arc;

use super::value::{HINT, count_of, hint_for, hint_of, put_value_of, value_of};
use super::{BLinkIndex, ROW_ID};
use crate::engine::tree::hints::NO_LEAF;
use crate::error::{Code, Result, SqlError};
use crate::index::{Cut, Job, Key, LoadKind, Pieces, RangeJob, SortedLoad};
use crate::spill::{Area, Records, WorkAreas};
use crate::storage::RowId;

/// An entry's tree key, how many versions it counts and the hint of the
/// first.
type Counted = (Vec<u8>, u32, u64);

/// The entries of sorted records, those alike counted as one.
struct Counting<'a> {
    index: &'a BLinkIndex,
    sorted: Peekable<Records>,
}

/// The tree key of `record`, all but its value.
fn key_of(record: &[u8]) -> &[u8] {
    record.get(..record.len().saturating_sub(HINT)).unwrap_or_default()
}

impl Iterator for Counting<'_> {
    type Item = Result<Counted>;

    fn next(&mut self) -> Option<Result<Counted>> {
        let first = match self.sorted.next()? {
            Ok(first) => first,
            Err(e) => return Some(Err(e)),
        };
        let key = key_of(&first).to_vec();
        let hint = match first.get(first.len().saturating_sub(HINT)..).map_or(Ok(NO_LEAF), hint_of) {
            Ok(hint) => hint,
            Err(e) => return Some(Err(e)),
        };
        let mut count = 1_u32;
        while self.sorted.next_if(|next| next.as_ref().ok().map(|n| key_of(n)) == Some(key.as_slice())).is_some() {
            count = count.saturating_add(1);
        }
        for _ in 0..count {
            self.index.keys.added(key.get(..key.len().saturating_sub(ROW_ID)).unwrap_or_default());
        }
        Some(Ok((key, count, hint)))
    }
}

/// The hint of an entry given `hint` whose old value, if there, has `old`.
/// Of the two, the one whose record sorts first is kept, as the first of
/// records alike is kept as they are merged, so runs loaded apart in any
/// order keep the hint of one merged load (RULES.md D1566).
fn kept_hint(hint: u64, old: Option<u64>) -> u64 {
    old.filter(|old| value_of(1, *old) < value_of(1, hint)).unwrap_or(hint)
}

impl BLinkIndex {
    /// Adds `batch`, entries in key order, to the tree writers change, each
    /// count added to the one there and its hint kept if it has none.
    fn put_batch(&self, batch: &[Counted]) -> Result<()> {
        let keys: Vec<(&[u8], usize)> = batch.iter().map(|(key, _, _)| (key.as_slice(), key.len().saturating_sub(ROW_ID))).collect();
        let mut change = |n: usize, old: Option<&[u8]>, into: &mut Vec<u8>| {
            let Some(&(_, count, hint)) = batch.get(n) else { return Ok(()) };
            let had = old.map_or(Ok(0), count_of)?;
            let hint = kept_hint(hint, old.map(hint_of).transpose()?);
            put_value_of(into, had.saturating_add(count), hint);
            Ok(())
        };
        self.tree.update_sorted(&keys, &mut change).map(drop)
    }

    /// Takes the counted entries of `counting` beside the writers, a batch
    /// of about `bytes` of keys at a time.
    fn put_beside(&self, counting: Counting<'_>, bytes: usize) -> Result<()> {
        let (mut batch, mut held) = (Vec::new(), 0_usize);
        for entry in counting {
            let entry = entry?;
            held = held.saturating_add(entry.0.len());
            batch.push(entry);
            if held >= bytes {
                self.put_batch(&batch)?;
                (batch, held) = (Vec::new(), 0);
            }
        }
        self.put_batch(&batch)
    }
}

impl SortedLoad for BLinkIndex {
    fn records(&self, (key, row): (&Key, RowId), _work: (&WorkAreas, Area), out: &mut Vec<Vec<u8>>) -> Result<()> {
        let mut record = self.entry(key, row)?;
        record.extend_from_slice(&value_of(1, hint_for(row, None)?));
        out.push(record);
        Ok(())
    }

    fn load_sorted(&self, sorted: Records, kind: LoadKind, (_, area): (&WorkAreas, Area)) -> Result<()> {
        let counting = Counting { index: self, sorted: sorted.peekable() };
        match kind {
            LoadKind::Whole => self.tree.load(&mut counting.map(|entry| entry.map(|(key, count, hint)| (key, value_of(count, hint))))),
            LoadKind::BesideWriters => self.put_beside(counting, area.batch.max(1)),
        }
    }

    /// Beside writers its runs are loaded apart, at once, as each batch of
    /// sorted inserts adds its counts to those there (RULES.md D1566).
    fn loads_runs(&self, kind: LoadKind) -> bool {
        kind == LoadKind::BesideWriters
    }

    /// A whole load's records are cut by their tree keys, so the versions
    /// of one entry fall in one range (RULES.md D1568).
    fn cut(&self, kind: LoadKind) -> Option<Cut> {
        let cut: Cut = key_of;
        (kind == LoadKind::Whole).then_some(cut)
    }

    /// Each range is loaded into leaves of its own on any of the fill's
    /// workers, and they are joined (RULES.md D1568).
    fn load_ranges(&self, ranges: Vec<Records>, kind: LoadKind, work: (&WorkAreas, Area), pieces: &dyn Pieces) -> Result<()> {
        if kind != LoadKind::Whole {
            return self.load_sorted(Box::new(ranges.into_iter().flatten()), kind, work);
        }
        RangeJob::joined(&Arc::new(RangeJob::new(ranges)), pieces, &self.tree)
    }

    fn piece(&self, job: &Job, n: usize) -> Result<()> {
        let job =
            job.downcast_ref::<RangeJob>().ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a b-tree ran a piece of a job not its own"))?;
        job.run(n, |sorted| {
            let counting = Counting { index: self, sorted: sorted.peekable() };
            self.tree.load_range(&mut counting.map(|entry| entry.map(|(key, count, hint)| (key, value_of(count, hint)))))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1566. Of the hints of records alike in
    /// two runs loaded apart, the one whose record sorts first is kept,
    /// whichever run came first.
    ///
    /// MC/DC of the decision to keep the old hint, one there and its record
    /// sorting first. A hint of 5 over an old 3 and over none are the pair
    /// of the first condition, one there against none. A hint of 5 over an
    /// old 3 and a hint of 3 over an old 5 are the pair of the second, the
    /// old record sorting first against after.
    #[test]
    fn of_two_hints_alike_the_one_sorting_first_is_kept() {
        assert_eq!(kept_hint(5, Some(3)), 3, "the old sorts first");
        assert_eq!(kept_hint(5, None), 5, "none there");
        assert_eq!(kept_hint(3, Some(5)), 3, "the new sorts first");
        assert_eq!(kept_hint(3, Some(5)), kept_hint(5, Some(3)), "either order keeps one");
    }
}
