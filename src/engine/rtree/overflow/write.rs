//! \[DESIGN\] A rectangle's entries changed, moved to the overflow tree and
//! back (RULES.md D2752). Every change of a rectangle holds its stripe
//! lock, so no other writer changes its entries meanwhile, though splits
//! and merges may move them between leaves. A search for one entry walks
//! the leaves that meet the rectangle, as any exact search does, and
//! compares the rectangle's entries alone. Without an entry standing for
//! overflow rows the rectangle has at most the threshold of ordinary
//! entries, as an insert that would pass it moves those of the leaf with
//! the most to the overflow tree. With one it has no more ordinary entries
//! than it had then, as each new row goes to the overflow tree. So a look
//! up compares at most the threshold and one more, and one seek.
//!
//! A remove that leaves the rows of the overflow tree and the ordinary
//! entries together at half the threshold or less collapses the rows back
//! into ordinary entries of the leaf, if they fit it. The half is the
//! hysteresis. A rectangle that moved to the overflow tree takes half the
//! threshold of removes before it comes back, and half again of inserts
//! before it goes once more, so a rectangle whose rows come and go about
//! the threshold moves its rows once in as many changes as half the
//! threshold, not on every change. Rows that do not fit their leaf stay
//! in the overflow tree, and the last one's remove takes the entry out.

use super::super::node::{Entry, Node, OVERFLOWED};
use super::super::scan::Walk;
use super::super::write::{Delta, too_many};
use super::super::{RTree, corrupt};
use super::{key, word};
use crate::disk::pager::PageId;
use crate::engine::locks::NodeLock;
use crate::engine::tree::Update;
use crate::error::Result;
use crate::index::visited;
use crate::spatial::Bounds;
use crate::storage::RowId;

/// What a search for one row's entry of a rectangle found.
#[derive(Default)]
pub(in super::super) struct Found {
    /// The leaf with the row's ordinary entry.
    pub(in super::super) exact: Option<PageId>,
    /// The leaf with the entry standing for the rectangle's overflow rows,
    /// and that entry.
    pub(in super::super) marker: Option<(PageId, Entry)>,
    /// The rectangle's ordinary entries read.
    ordinary: usize,
    /// The leaf with the most of them, and how many.
    most: Option<(PageId, usize)>,
    /// The rectangle's entries compared with the row.
    pub(in super::super) compared: usize,
}

impl RTree {
    /// The entries of `bounds` that a search for `row`'s compares, read
    /// leaf by leaf until the row's ordinary entry or the last leaf.
    pub(in super::super) fn found(&self, bounds: Bounds, row: RowId) -> Result<Found> {
        let mut walk = Walk::new(self.clone(), Some(bounds));
        let mut found = Found::default();
        while let Some((id, node)) = walk.leaf()? {
            let mut here = 0_usize;
            for entry in node.entries.iter().filter(|e| e.bounds == bounds) {
                found.compared = found.compared.saturating_add(1);
                if entry.overflowed() {
                    found.marker = Some((id, *entry));
                } else if entry.id == row {
                    found.exact = Some(id);
                    return Ok(found);
                } else {
                    here = here.saturating_add(1);
                }
            }
            found.ordinary = found.ordinary.saturating_add(here);
            if here > found.most.map_or(0, |(_, most)| most) {
                found.most = Some((id, here));
            }
        }
        Ok(found)
    }

    /// Whether `row` has an entry of `bounds`, its ordinary entry or a row
    /// of the rectangle's overflow tree. The entries compared, the
    /// rectangle's, are counted for tests (`index/visited.rs`).
    ///
    /// # Errors
    ///
    /// Storage errors or malformed links.
    pub fn holds(&self, bounds: Bounds, row: RowId) -> Result<bool> {
        let _pin = self.pin();
        let found = self.found(bounds, row)?;
        let mut compared = found.compared;
        let held = match (found.exact, found.marker) {
            (Some(_), _) => true,
            (None, Some((_, marker))) => {
                compared = compared.saturating_add(1);
                self.overflowed()?.get(&key(bounds, marker.id, row))?.is_some()
            }
            (None, None) => false,
        };
        visited(compared);
        Ok(held)
    }

    /// Adds `count` references to `(bounds, row)`, the caller holding the
    /// rectangle's stripe lock.
    pub(in super::super) fn insert_counted(&self, bounds: Bounds, row: RowId, count: u64) -> Result<()> {
        loop {
            let found = self.found(bounds, row)?;
            visited(found.compared);
            if let Some(leaf) = found.exact {
                if self.change_at(leaf, (bounds, row), Delta::Add(count))? {
                    return Ok(());
                }
            } else if let Some((leaf, marker)) = found.marker {
                if self.add_overflowed((leaf, marker), row, count)? {
                    return Ok(());
                }
            } else if let Some((leaf, _)) = found.most.filter(|_| found.ordinary >= self.overflow_threshold()) {
                if self.overflow_leaf(leaf, bounds, (row, count))? {
                    return Ok(());
                }
            } else {
                return self.add(bounds, row, count);
            }
        }
    }

    /// Removes one reference to `(bounds, row)`, the caller holding the
    /// rectangle's stripe lock, and gives the leaf that lost an entry, if
    /// one may have.
    pub(in super::super) fn remove_counted(&self, bounds: Bounds, row: RowId) -> Result<Option<PageId>> {
        loop {
            let found = self.found(bounds, row)?;
            visited(found.compared);
            if let Some(leaf) = found.exact {
                if self.change_at(leaf, (bounds, row), Delta::Remove)? {
                    return Ok(Some(leaf));
                }
                continue;
            }
            let Some((leaf, marker)) = found.marker else { return Ok(None) };
            if let Some(changed) = self.remove_overflowed((leaf, marker), row, found.ordinary)? {
                return Ok(changed.then_some(leaf));
            }
        }
    }

    /// Leaf `id` read under its lock, and where `marker` is in it, if it
    /// still is and the leaf is not retired.
    fn held_marker(&self, id: PageId, marker: &Entry) -> Result<Option<(NodeLock<'_>, Node, usize)>> {
        let held = self.inner.locks.lock(id)?;
        let node = self.read(id)?;
        let at = node.entries.iter().position(|e| e.overflowed() && e.bounds == marker.bounds && e.id == marker.id);
        Ok(at.filter(|_| !node.retired).map(|at| (held, node, at)))
    }

    /// Adds `count` references to `row` among the rows `marker`, in leaf
    /// `id`, stands for, or false if the entry moved.
    fn add_overflowed(&self, (id, marker): (PageId, Entry), row: RowId, count: u64) -> Result<bool> {
        let Some((_held, mut node, at)) = self.held_marker(id, &marker)? else { return Ok(false) };
        let overflow = self.overflowed()?;
        let row_key = key(marker.bounds, marker.id, row);
        let mut added = false;
        overflow.update(&row_key, |old| {
            added = old.is_none();
            let now = if let Some(old) = old {
                word(old)?.checked_add(count).filter(|n| n & OVERFLOWED == 0).ok_or_else(too_many)?
            } else {
                count
            };
            Ok(Update::Put(now.to_be_bytes().to_vec()))
        })?;
        visited(1);
        if !added {
            return Ok(true);
        }
        let entry = node.entries.get_mut(at).ok_or_else(|| corrupt("an entry just found is missing"))?;
        let rows = entry.rows().checked_add(1).filter(|n| n & OVERFLOWED == 0).ok_or_else(too_many)?;
        entry.value = OVERFLOWED | rows;
        if let Err(error) = self.store(id, &node) {
            // The row's key is taken back, so the failed insert adds no
            // reference. Failing that leaves a row no count names, which a
            // remove of it takes out, and the write's error is kept.
            let _ = overflow.delete(&row_key);
            return Err(error);
        }
        Ok(true)
    }

    /// Removes one reference to `row` among the rows `marker`, in leaf
    /// `id`, stands for, the rectangle having `ordinary` ordinary entries
    /// too. It says whether the leaf lost an entry, or none if the entry
    /// moved. The last row's remove takes the entry out, and one that
    /// leaves few enough collapses them (the module's documentation).
    fn remove_overflowed(&self, (id, marker): (PageId, Entry), row: RowId, ordinary: usize) -> Result<Option<bool>> {
        let Some((held, mut node, at)) = self.held_marker(id, &marker)? else { return Ok(None) };
        let left = node.entries.get(at).map_or(0, Entry::rows).saturating_sub(1);
        if self.collapses(left, ordinary) && !self.fits(&node, left) {
            // A split first makes room in the half that keeps the entry.
            drop(held);
            self.split_for_room(id)?;
            return Ok(None);
        }
        let overflow = self.overflowed()?;
        let row_key = key(marker.bounds, marker.id, row);
        let mut gone = false;
        overflow.update(&row_key, |old| {
            let Some(old) = old else { return Ok(Update::Keep) };
            let count = word(old)?;
            gone = count <= 1;
            Ok(if gone { Update::Remove } else { Update::Put(count.saturating_sub(1).to_be_bytes().to_vec()) })
        })?;
        visited(1);
        if !gone {
            return Ok(Some(false));
        }
        let rows = left;
        let collapsed = self.collapsed(&node, (at, rows), ordinary)?;
        let shrunk = collapsed.is_some() || rows == 0;
        if let Some(entries) = collapsed {
            drop(node.entries.splice(at..=at, entries));
        } else if rows == 0 {
            node.entries.remove(at);
        } else {
            node.entries.get_mut(at).ok_or_else(|| corrupt("an entry just found is missing"))?.value = OVERFLOWED | rows;
        }
        if let Err(error) = self.store(id, &node) {
            // The row's key comes back, so the failed remove takes no
            // reference. The write's error is the one kept.
            let _ = overflow.insert(&row_key, &1_u64.to_be_bytes());
            return Err(error);
        }
        if shrunk && rows > 0 {
            self.drop_later(marker.bounds, marker.id);
        }
        Ok(Some(shrunk))
    }

    /// The ordinary entries `node`'s entry at `at` collapses into, its
    /// `rows` rows left, if they and the rectangle's `ordinary` entries are
    /// at most half the threshold and fit the leaf in its place.
    fn collapsed(&self, node: &Node, (at, rows): (usize, u64), ordinary: usize) -> Result<Option<Vec<Entry>>> {
        if !self.collapses(rows, ordinary) || !self.fits(node, rows) {
            return Ok(None);
        }
        let rows_left = usize::try_from(rows).unwrap_or(usize::MAX);
        let marker = node.entries.get(at).ok_or_else(|| corrupt("an entry just found is missing"))?;
        let entries: Vec<Entry> = self
            .overflow_rows(marker)?
            .take(rows_left.saturating_add(1))
            .map(|found| found.map(|(row, count)| Entry { bounds: marker.bounds, id: row, value: count }))
            .collect::<Result<_>>()?;
        if entries.len() != rows_left {
            return Err(corrupt("an entry's count of overflow rows differs from its rows"));
        }
        Ok(Some(entries))
    }

    /// Whether `rows` rows left in the overflow tree, beside `ordinary`
    /// ordinary entries, come back as ordinary entries. None do of no rows,
    /// whose entry just goes.
    fn collapses(&self, rows: u64, ordinary: usize) -> bool {
        let half = self.overflow_threshold().checked_div(2).unwrap_or_default();
        rows > 0 && usize::try_from(rows).unwrap_or(usize::MAX).saturating_add(ordinary) <= half
    }

    /// Whether `node` holds `rows` ordinary entries in place of one.
    fn fits(&self, node: &Node, rows: u64) -> bool {
        let rows = usize::try_from(rows).unwrap_or(usize::MAX);
        node.entries.len().saturating_sub(1).saturating_add(rows) <= self.inner.capacity
    }

    /// Moves the ordinary entries of `bounds` in leaf `id`, with `row`'s
    /// new one of `count` references, to a new generation of the overflow
    /// tree, one entry standing for them in their place. False if the leaf
    /// was retired or has none of them now.
    fn overflow_leaf(&self, id: PageId, bounds: Bounds, (row, count): (RowId, u64)) -> Result<bool> {
        let _held = self.inner.locks.lock(id)?;
        let mut node = self.read(id)?;
        let moved: Vec<(RowId, u64)> =
            node.entries.iter().filter(|e| e.bounds == bounds && !e.overflowed()).map(|e| (e.id, e.value)).collect();
        if node.retired || moved.is_empty() {
            return Ok(false);
        }
        let overflow = self.overflow_made()?;
        let generation = super::generation(&overflow)?;
        let rows = u64::try_from(moved.len()).map_err(|_| too_many())?.saturating_add(1);
        let mut written = Vec::with_capacity(moved.len().saturating_add(1));
        let made = moved.into_iter().chain([(row, count)]).try_for_each(|(moved_row, moved_count)| {
            overflow.insert(&key(bounds, generation, moved_row), &moved_count.to_be_bytes())?;
            written.push(moved_row);
            Ok(())
        });
        let made = made.and_then(|()| {
            node.entries.retain(|e| e.bounds != bounds || e.overflowed());
            node.entries.push(Entry { bounds, id: generation, value: OVERFLOWED | rows });
            self.store(id, &node)
        });
        if let Err(error) = made {
            // No entry names the generation, so its rows go now. Rows left
            // by a failure here cost space only; the error is the one kept.
            for written_row in written {
                let _ = overflow.delete(&key(bounds, generation, written_row));
            }
            return Err(error);
        }
        Ok(true)
    }
}
