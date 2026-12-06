//! \[DESIGN\] A row table's scan split into morsels (RULES.md D290). The
//! morsels are ranges of row ids, together all of them. A table of the row
//! store is cut every so many ids, as many as hold on average the rows
//! asked of a morsel. One that holds groups of frozen rows is cut at the
//! starts of its groups, so no group is read by two morsels. Its tree's
//! rows past the last group are cut as a row table's are. The split holds
//! its reader, the directory of groups as it was when split, and the zones
//! a condition may match. Each morsel so reads what the whole scan would
//! (`rows/scan.rs`), on any thread.
//!
//! A split may instead be cut where another member of a replica group cut
//! its own (`split/at.rs`, RULES.md D1508). Its groups are its own, so one
//! may straddle a cut, and a morsel then reads each group its ids touch,
//! its rows clipped to them.

mod at;

pub(in crate::engine::rows) use at::inside;

mod versions;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::frozen::{Batched, Directory, Merged, Merging, Vetting};
use super::mvcc::{Read, Reader};
use super::{RowTable, row_id};
use crate::error::Result;
use crate::storage::{Batches, Conjunct, Conjunction, Cuts, Ramp, RowId, Rows, Split, VettedBatches, unvetted};
use crate::txn::TxId;

/// A row table's scan split at row ids.
pub(super) struct RowSplit {
    table: Arc<RowTable>,
    reader: Reader,
    /// The columns decoded, those asked for, then the condition's.
    columns: Vec<usize>,
    /// How many of `columns` were asked for, the batches' vectors.
    asked: usize,
    condition: Option<Conjunction>,
    /// The groups as they were when it was split, if it reads any.
    directory: Option<Arc<Directory>>,
    /// The ranges of the zones the condition may match (`rows/zones.rs`),
    /// as they were when it was split.
    zones: Vec<(RowId, Option<RowId>)>,
    /// The first row id of each morsel after the first, which begins at 0.
    cuts: Vec<RowId>,
    /// Whether its cuts were given, not made at its groups' starts, so a
    /// group may straddle one and its rows are clipped to a morsel's ids.
    clipped: bool,
}

impl RowTable {
    /// The rows `tx` sees, `columns` decoded, of only those `condition`
    /// matches if given, as `scan_rows` reads them, split into morsels of
    /// about `rows` rows each.
    ///
    /// # Errors
    ///
    /// As the reader, the read's note or the directory fail.
    pub(super) fn split_of(self: Arc<Self>, tx: TxId, columns: &[usize], condition: Option<Conjunction>, rows: usize) -> Result<RowSplit> {
        self.split_by(tx, (columns, condition), |table, directory| (table.cuts(directory, rows.max(1)), false))
    }

    /// As `split_of`, its morsels cut where `cut` says of the table and its
    /// directory, and whether its groups' rows are clipped to them.
    fn split_by(
        self: Arc<Self>,
        tx: TxId,
        (columns, condition): (&[usize], Option<Conjunction>),
        cut: impl FnOnce(&RowTable, &Directory) -> (Vec<RowId>, bool),
    ) -> Result<RowSplit> {
        let reader = self.reader(tx)?;
        self.note_read(tx, || Read::scan(condition.as_ref(), columns))?;
        let asked = columns.len();
        let mut columns = columns.to_vec();
        columns.extend(condition.iter().flat_map(Conjunction::columns));
        let directory = self.directory_for(reader)?;
        let reads_groups = self.frozen.columns().is_some() || !directory.groups.is_empty();
        let (cuts, clipped) = cut(self.as_ref(), &directory);
        // Judged once for every morsel, of a table read through its groups
        // too, whose tree's rows each morsel reads by them (RULES.md D1052).
        let zones = self.zones.ranges(condition.as_ref());
        let directory = reads_groups.then_some(directory);
        Ok(RowSplit { table: self, reader, columns, asked, condition, directory, zones, cuts, clipped })
    }

    /// Where morsels of about `rows` rows each begin, after the first. One
    /// begins at the first group past each `rows` rows of groups. Then one
    /// begins every so many ids of the tree's rows past the groups, as many
    /// as hold `rows` rows of them on average, up to the next id to be given.
    fn cuts(&self, directory: &Directory, rows: usize) -> Vec<RowId> {
        let mut cuts = Vec::new();
        let mut held = 0_usize;
        for entry in &directory.groups {
            if held >= rows {
                cuts.push(entry.summary.first);
                held = 0;
            }
            held = held.saturating_add(usize::try_from(entry.summary.rows).unwrap_or(usize::MAX));
        }
        let from = directory.groups.last().map_or(0, |e| e.summary.last.saturating_add(1));
        let next = self.next.load(Ordering::Acquire);
        let frozen = usize::try_from(directory.rows()).unwrap_or(usize::MAX);
        let tree = self.counted.live.load(Ordering::Acquire).saturating_sub(frozen);
        let span = next.saturating_sub(from);
        let Some(morsels) = u64::try_from(tree.div_ceil(rows)).ok().filter(|&m| m > 1 && span > 0) else { return cuts };
        let width = span.div_ceil(morsels).max(1);
        let past = if held > 0 { Some(from) } else { None };
        cuts.extend(past.into_iter().chain((1..morsels).map(|m| from.saturating_add(m.saturating_mul(width)))).filter(|&c| c > 0));
        cuts.dedup();
        cuts
    }
}

impl RowSplit {
    /// The batches of the groups of `directory` within `range`, a
    /// morsel's row ids, then of its tree's rows of the range, of the
    /// columns `asked`, those of `given.0` late and those of `given.1`
    /// measured.
    fn frozen_batches(
        &self,
        directory: &Arc<Directory>,
        (range, asked): ((RowId, Option<RowId>), Vec<usize>),
        given: (&[usize], &[usize]),
    ) -> Batched {
        let part = self.part(directory, range);
        let what = (asked, self.condition.clone());
        let batched = Batched::within(Arc::clone(&self.table), (self.reader, part), what, self.zones_within(range)).asked(given);
        if self.clipped { batched.clipped(range) } else { batched }
    }

    /// The row ids of morsel `n`, from its first up to, not including, its
    /// end, if it has one. None past the last.
    fn range(&self, n: usize) -> Option<(RowId, Option<RowId>)> {
        let first = if n == 0 { 0 } else { *self.cuts.get(n.checked_sub(1)?)? };
        Some((first, self.cuts.get(n).copied()))
    }

    /// The part of `directory` a morsel of `range` reads, its groups
    /// wholly within it, or of a split cut where given, every group it
    /// touches.
    fn part(&self, directory: &Arc<Directory>, range: (RowId, Option<RowId>)) -> Arc<Directory> {
        if self.clipped { at::part_touching(directory, range) } else { part_within(directory, range) }
    }

    /// The ranges of the zones the condition may match within `range`.
    fn zones_within(&self, (first, end): (RowId, Option<RowId>)) -> Vec<(RowId, Option<RowId>)> {
        let within = |(from, to): &(RowId, Option<RowId>)| {
            let from = (*from).max(first);
            let to = match (*to, end) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            to.is_none_or(|t| from < t).then_some((from, to))
        };
        self.zones.iter().filter_map(within).collect()
    }

    /// The rows of the tree in `range` that its reader sees, of the zones
    /// the condition may match.
    fn tree_rows(&self, range: (RowId, Option<RowId>)) -> Rows {
        let ranges = self.zones_within(range);
        let (table, reader, columns) = (Arc::clone(&self.table), self.reader, self.columns.clone());
        Box::new(RowTable::ranged(&self.table, ranges).filter_map(move |entry| {
            let found = entry.and_then(|(key, newest)| {
                let id = row_id(&key)?;
                let Some(record) = table.visible_from(newest, reader)? else { return Ok(None) };
                Ok(Some((id, table.decode(id, &record, Some(&columns))?)))
            });
            found.transpose()
        }))
    }
}

/// The part of `directory` that holds its groups wholly within `range`, a
/// morsel's row ids.
fn part_within(directory: &Arc<Directory>, range: (RowId, Option<RowId>)) -> Arc<Directory> {
    let groups = directory.groups.get(within(&directory.groups, ids_of, range)).unwrap_or_default();
    Arc::new(Directory::part(directory, groups.to_vec()))
}

/// The first and last row ids of a group.
fn ids_of(entry: &Arc<super::frozen::Entry>) -> (RowId, RowId) {
    (entry.summary.first, entry.summary.last)
}

/// \[DESIGN\] (RULES.md D3851) Where the spans wholly within `range` lie
/// in `spans`, whose ids `ids` gives, each from its first up to its last.
/// The spans are in row id order and disjoint, as a directory's groups
/// are, so those within a range are a run of them, found by two binary
/// searches as a zone map's entries are. Each morsel so finds its groups
/// in steps that grow with the log of the groups, not with all of them.
fn within<T>(spans: &[T], ids: impl Fn(&T) -> (RowId, RowId), (first, end): (RowId, Option<RowId>)) -> std::ops::Range<usize> {
    let from = spans.partition_point(|s| ids(s).0 < first);
    let to = end.map_or(spans.len(), |end| spans.partition_point(|s| ids(s).1 < end));
    from..to.max(from)
}

impl Split for RowSplit {
    fn morsels(&self) -> usize {
        self.cuts.len().saturating_add(1)
    }

    fn morsel(&self, n: usize) -> Rows {
        let Some(range) = self.range(n) else { return Box::new(std::iter::empty()) };
        let Some(directory) = &self.directory else { return self.tree_rows(range) };
        let part = self.part(directory, range);
        let what = (self.columns.clone(), self.condition.clone());
        let merged = Merged::within(Arc::clone(&self.table), (Merging::Seen(self.reader), part), what, range);
        if self.clipped { at::clipped(Box::new(merged), range) } else { Box::new(merged) }
    }

    /// Of a table of the row store, its tree's records in the morsel's
    /// range decoded straight into vectors, as its scan by batch reads them
    /// (`rows/scan.rs`). Of the column store, its groups within the range
    /// read a vector at a time from their chunks, then its tree's rows of
    /// the range (`frozen/batches.rs`), with its columns of `late` as their
    /// places (`frozen/late.rs`).
    fn morsel_batches(&self, n: usize, late: &[usize]) -> Option<Batches> {
        self.morsel_measured(n, (late, &[]))
    }

    /// \[DESIGN\] As `morsel_batches`, its groups' columns of `given.1`
    /// measured, late with their octet lengths (RULES.md D1267,
    /// `frozen/batches/measured.rs`).
    fn morsel_measured(&self, n: usize, given: (&[usize], &[usize])) -> Option<Batches> {
        let range = self.range(n)?;
        let asked = self.columns.get(..self.asked)?.to_vec();
        let Some(directory) = &self.directory else {
            return Some(Arc::clone(&self.table).gathered_in((self.reader, Ramp::whole()), &asked, self.zones_within(range)));
        };
        Some(Box::new(self.frozen_batches(directory, (range, asked), given)))
    }

    /// \[DESIGN\] Of the column store, each batch of the morsel's groups
    /// with what the scan judged of it (RULES.md D1266,
    /// `frozen/batches/vetted.rs`). Of the row store nothing is said.
    fn morsel_vetted(&self, n: usize, given: (&[usize], &[usize])) -> Option<VettedBatches> {
        let Some(directory) = &self.directory else { return self.morsel_measured(n, given).map(unvetted) };
        let asked = self.columns.get(..self.asked)?.to_vec();
        Some(Box::new(Vetting(self.frozen_batches(directory, (self.range(n)?, asked), given))))
    }

    /// Its morsels as they are cut, their scans told `more` after the
    /// condition, its column decoded after those asked for as the
    /// condition's are. The zones are those the condition alone may
    /// match, which hold every row `more` is true of.
    fn told(&self, more: Conjunct) -> Option<Arc<dyn Split>> {
        let mut columns = self.columns.clone();
        columns.extend(more.columns());
        let mut condition = self.condition.clone().unwrap_or_else(|| Conjunction(Vec::new()));
        condition.0.push(more);
        Some(Arc::new(RowSplit {
            table: Arc::clone(&self.table),
            reader: self.reader,
            columns,
            asked: self.asked,
            condition: Some(condition),
            directory: self.directory.clone(),
            zones: self.zones.clone(),
            cuts: self.cuts.clone(),
            clipped: self.clipped,
        }))
    }

    /// \[DESIGN\] (RULES.md D1508) Its row ids, which mean the same rows
    /// on every member of its replica group.
    fn cuts(&self) -> Option<Cuts> {
        Some(Cuts::Rows(self.cuts.clone()))
    }
}

// Unit tests of the groups each morsel finds against a filter of them
// all, and of the steps it takes as the groups grow (RULES.md D3851).
#[cfg(test)]
mod tests;
