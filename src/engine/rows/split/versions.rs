//! \[DESIGN\] A row table's versions split into morsels, for the workers of
//! a parallel fill of an index (RULES.md D1520). They are the versions
//! `RowTable::versions_as_of` gives, each once. The first morsel holds the
//! versions awaiting collection. Each other is a range of row ids cut as a
//! scan's split cuts them (`rows/split.rs`), at the starts of the groups of
//! frozen rows and then every so many ids of the tree's. A range gives its
//! frozen rows the tree has no entry for, then each of its tree's rows'
//! versions. The split holds the directory of groups as it was when split,
//! so no entry of a row frozen since is taken out before its morsel is read,
//! as the serial read holds it to its end.

use std::iter;
use std::sync::Arc;

use super::part_within;
use crate::engine::rows::frozen::{Directory, Merged, Merging};
use crate::engine::rows::{RowTable, row_id};
use crate::storage::{RowId, Rows, Split};
use crate::txn::Timestamp;

/// A row table's versions split at row ids.
pub(in crate::engine::rows) struct VersionSplit {
    table: Arc<RowTable>,
    /// The horizon collection has reached, and the snapshot read as of.
    within: (Timestamp, Timestamp),
    columns: Vec<usize>,
    /// The groups as they were when it was split.
    directory: Arc<Directory>,
    /// The first row id of each range after the first, which begins at 0.
    cuts: Vec<RowId>,
}

impl RowTable {
    /// The versions `versions_as_of` gives, `columns` decoded, split into
    /// morsels of about `rows` rows each. None if the directory of groups
    /// cannot be read, and the serial read then raises what failed.
    pub(in crate::engine::rows) fn versions_split(
        self: Arc<Self>,
        horizon: Timestamp,
        as_of: Timestamp,
        columns: &[usize],
        rows: usize,
    ) -> Option<Arc<dyn Split>> {
        let directory = self.frozen.directory().ok()?;
        let within = (self.collected_horizon(horizon), as_of);
        let cuts = self.cuts(&directory, rows.max(1));
        Some(Arc::new(VersionSplit { table: self, within, columns: columns.to_vec(), directory, cuts }))
    }
}

impl VersionSplit {
    /// The row ids of range `n`, from its first up to, not including, its
    /// end, if it has one. None past the last.
    fn range(&self, n: usize) -> Option<(RowId, Option<RowId>)> {
        let first = if n == 0 { 0 } else { *self.cuts.get(n.checked_sub(1)?)? };
        Some((first, self.cuts.get(n).copied()))
    }

    /// The versions awaiting collection that a reader at or after the
    /// horizon may read, or that commits at or before the snapshot made.
    fn pending(&self) -> Rows {
        let (horizon, as_of) = self.within;
        let keep: Box<dyn Fn(Timestamp, bool) -> bool + Send> = Box::new(move |at, own| if own { at <= as_of } else { at <= horizon });
        Box::new(self.table.pending(keep, Some(&self.columns)).map(|read| read.map(|(id, row, _)| (id, row))))
    }
}

impl Split for VersionSplit {
    fn morsels(&self) -> usize {
        self.cuts.len().saturating_add(2)
    }

    fn morsel(&self, n: usize) -> Rows {
        let Some(at) = n.checked_sub(1) else { return self.pending() };
        let Some(range) = self.range(at) else { return Box::new(iter::empty()) };
        let part = part_within(&self.directory, range);
        let what = (self.columns.clone(), None);
        let frozen = Merged::within(Arc::clone(&self.table), (Merging::FrozenOnly, part), what, range);
        let (table, within, columns) = (Arc::clone(&self.table), self.within, self.columns.clone());
        let tree = RowTable::range(&self.table, range).flat_map(move |entry| {
            let found = entry.and_then(|(key, newest)| table.versions_of(row_id(&key)?, newest, within, &columns));
            match found {
                Ok(found) => found.into_iter().map(Ok).collect::<Vec<_>>(),
                Err(e) => vec![Err(e)],
            }
        });
        Box::new(frozen.chain(tree))
    }
}

// Unit tests of the morsels' versions against the serial read's (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
