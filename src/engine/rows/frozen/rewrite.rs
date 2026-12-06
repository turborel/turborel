//! \[DESIGN\] Frozen row groups written again (RULES.md D31). A group is
//! written again once the tree has entries over its range of row ids for
//! COLUMNSTORE.REWRITE_FRACTION of its rows or more. Those are frozen rows
//! changed or deleted, or rows given ids in its range late. Each entry
//! committed before every snapshot is folded in. A deletion drops its row,
//! an update gives its values, and a row added takes its place. The group
//! is then replaced in the directory, and the entries folded are taken out
//! of the tree as a freeze takes out its rows' (`freeze.rs`). An entry not
//! yet committed so stays, read before the group's values, which hold its
//! row as it was. Every group is written again to the table's pages, a
//! load's extent too, as a segment takes no new page (RULES.md D1146).
//!
//! A group is also written again if it is stale against options changed
//! since (`stale`). That is a group whose rows are sorted by other columns
//! than COLUMNSTORE.ORDER names, or that keeps Bloom filters or sketches of
//! other columns than COLUMNSTORE.BLOOM or COLUMNSTORE.SKETCH names, or is
//! of another layout than COLUMNSTORE.LAYOUT says. `MOST_REWRITES` are
//! written a call, and the maintenance thread calls again while any is
//! left.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::Entry;
use super::freeze::ordered;
use crate::engine::columns::group::{Group, Summary};
use crate::engine::columns::scan::rows;
use crate::engine::rows::options::Columns;
use crate::engine::rows::version::{Maker, Version};
use crate::engine::rows::{RowTable, key, row_id};
use crate::engine::tree::Direction;
use crate::error::Result;
use crate::storage::{Row, RowId};
use crate::txn::Timestamp;

/// \[DESIGN\] The most groups one call writes again, so a checkpoint, which
/// waits for the call, is not held long.
const MOST_REWRITES: usize = 2;

/// Whether `group` is sorted by other columns than `columns`'s
/// COLUMNSTORE.ORDER names, keeps Bloom filters of others than its
/// COLUMNSTORE.BLOOM names, was written for sketches of others than its
/// COLUMNSTORE.SKETCH names, or is of another layout than its
/// COLUMNSTORE.LAYOUT says.
fn stale_group(group: &Summary, columns: &Columns) -> bool {
    group.order != columns.order.places()
        || group.blooms != columns.bloom.places()
        || group.sketched != columns.sketch.places()
        || group.pax != columns.pax
}

/// Whether one of `groups` is stale (`stale_group`).
pub(super) fn stale(groups: &[Arc<Entry>], columns: &Columns) -> bool {
    groups.iter().any(|entry| stale_group(&entry.summary, columns))
}

/// Whether `entries` of a group of `rows` rows are COLUMNSTORE.REWRITE_FRACTION
/// of them or more, as `columns` says.
pub(super) fn due(entries: usize, rows: u32, columns: &Columns) -> bool {
    let entries = f64::from(u32::try_from(entries).unwrap_or(u32::MAX));
    columns.rewrite_fraction > 0.0 && entries >= columns.rewrite_fraction * f64::from(rows)
}

impl RowTable {
    /// Writes again the groups due, if enough frozen rows have been given
    /// entries since they were last looked at, or groups are stale. It
    /// folds in the entries committed at or before `cutoff`. Gives whether
    /// it wrote any.
    pub(in crate::engine::rows) fn rewrite_due(&self, columns: Columns, cutoff: Timestamp) -> Result<bool> {
        let shadowed =
            due(usize::try_from(self.frozen.shadowed.load(Ordering::Acquire)).unwrap_or(usize::MAX), columns.group_rows, &columns);
        let directory = self.groups()?;
        if !shadowed && !stale(&directory.groups, &columns) {
            return Ok(false);
        }
        if shadowed {
            self.frozen.shadowed.store(0, Ordering::Release);
        }
        let mut written = 0_usize;
        for entry in &directory.groups {
            if written >= MOST_REWRITES {
                // Looked at again at a later call.
                self.frozen.shadow();
                break;
            }
            let resorted = stale_group(&entry.summary, &columns);
            if !shadowed && !resorted {
                continue;
            }
            // A group no write touched has no entry to fold in; one a load
            // made, not yet committed before every snapshot, waits until it
            // is (`stamped.rs`).
            if (!resorted && entry.shadow.none()) || entry.stamp() != 0 {
                continue;
            }
            let entries = self.entries_in(&entry.summary)?;
            if resorted || due(entries.len(), entry.summary.rows, &columns) {
                self.rewrite(entry, (entries, cutoff), &columns)?;
                written = written.saturating_add(1);
            }
        }
        Ok(written > 0)
    }

    /// The tree's entries in `group`'s range of row ids.
    fn entries_in(&self, group: &Summary) -> Result<Vec<(RowId, Vec<u8>)>> {
        self.entries_between(group.first, group.last)
    }

    /// The tree's entries of row ids from `first` to `last`, both included.
    pub(super) fn entries_between(&self, first: RowId, last: RowId) -> Result<Vec<(RowId, Vec<u8>)>> {
        let (low, high) = (key(first), key(last));
        let mut found = Vec::new();
        for entry in self.tree.scan(Bound::Included(&low[..]), Bound::Included(&high[..]), Direction::Forward) {
            let (k, bytes) = entry?;
            found.push((row_id(&k)?, bytes));
        }
        Ok(found)
    }

    /// Writes `entry`'s group again, `entries` of its range committed at or
    /// before `cutoff` folded in, its rows sorted and its Bloom filters
    /// kept as `columns` says.
    fn rewrite(&self, entry: &Arc<Entry>, (entries, cutoff): (Vec<(RowId, Vec<u8>)>, Timestamp), columns: &Columns) -> Result<()> {
        let types = self.format.types();
        let all: Vec<usize> = (0..types.len()).collect();
        let old = self.group_of(entry, None)?;
        let pages = self.pages_for(&old)?;
        let old_ids = old.row_ids(&pages)?;
        let frozen = rows(&old, &pages, types, &all, (0, old.rows))?;
        // Each row id's row, or none if deleted. The group's rows come
        // first, then the entries folded in over them.
        let mut kept: BTreeMap<RowId, Option<Row>> = old_ids.into_iter().zip(frozen.into_iter().map(Some)).collect();
        let mut folded = Vec::new();
        for (id, bytes) in entries {
            let version = Version::parse(&bytes)?;
            let Maker::Committed(at) = version.maker else { continue };
            if at > cutoff {
                continue;
            }
            let row = if version.deleted { None } else { Some(self.decode(id, version.record, None)?) };
            kept.insert(id, row);
            folded.push((id, bytes));
        }
        let (new_ids, new_rows) = ordered(&columns.order, kept.into_iter().filter_map(|(id, row)| row.map(|r| (id, r))).collect());
        let (order, bloom, sketch) = (columns.order.places(), columns.bloom.places(), columns.sketch.places());
        let places = (order.as_slice(), bloom.as_slice(), sketch.as_slice());
        let group = if new_ids.is_empty() { None } else { Some(Group::write(&self.group_pages()?, types, (&new_ids, &new_rows), places)?) };
        self.publish((std::slice::from_ref(entry), group), folded)
    }
}
