//! \[DESIGN\] Failure-atomic logical changes. Splits and parent postings
//! happen before an insert gains a reference. Readers can traverse an
//! unfinished split, while writers help finish it before enlarging it.
//! Node locks are acquired bottom-up when posting; descent holds one.

use std::sync::atomic::Ordering;

use super::node::{Entry, MAX_LEVEL, Node, OVERFLOWED};
use super::{Meta, RTree, Visit, Visits, corrupt, meta_bytes};
use crate::disk::pager::PageId;
use crate::error::{Code, Result, SqlError};
use crate::spatial::{Bounds, partition};
use crate::storage::RowId;

/// A change to an entry's reference count.
#[derive(Clone, Copy)]
pub(super) enum Delta {
    Add(u64),
    Remove,
}

impl RTree {
    /// Changes the count of the ordinary entry `(bounds, row)` in leaf
    /// `id`, and says whether it was there. A leaf retired since it was
    /// found is not changed. The caller searches again, and finds the
    /// entry where reclamation put it.
    pub(super) fn change_at(&self, id: PageId, (bounds, row): (Bounds, RowId), delta: Delta) -> Result<bool> {
        let _held = self.inner.locks.lock(id)?;
        let mut node = self.read(id)?;
        let at = node.entries.iter().position(|e| e.id == row && e.bounds == bounds && !e.overflowed());
        let (Some(at), false) = (at, node.retired) else { return Ok(false) };
        let entry = node.entries.get_mut(at).ok_or_else(|| corrupt("an entry just found is missing"))?;
        match delta {
            Delta::Add(count) => entry.value = entry.value.checked_add(count).filter(|n| n & OVERFLOWED == 0).ok_or_else(too_many)?,
            Delta::Remove => entry.value = entry.value.saturating_sub(1),
        }
        if entry.value == 0 {
            node.entries.remove(at);
        }
        self.store(id, &node)?;
        Ok(true)
    }

    pub(super) fn add(&self, bounds: Bounds, row: RowId, count: u64) -> Result<()> {
        loop {
            let Some((visit, path)) = self.descend(bounds)? else { continue };
            let held = self.inner.locks.lock(visit.id)?;
            let mut node = self.read(visit.id)?;
            let covered = self.covers(path.last(), visit.id, bounds)?;
            if node.stamp != visit.stamp || node.pending || node.retired || !covered {
                continue;
            }
            if node.entries.len() >= self.inner.capacity {
                drop(held);
                self.finish_split(visit.id, path)?;
                continue;
            }
            node.entries.push(Entry { bounds, id: row, value: count });
            self.store(visit.id, &node)?;
            return Ok(());
        }
    }

    fn descend(&self, bounds: Bounds) -> Result<Option<(Visit, Vec<Visit>)>> {
        let mut visit = self.root()?;
        let mut path = Vec::new();
        loop {
            let held = self.inner.locks.lock(visit.id)?;
            let mut node = self.read(visit.id)?;
            if node.pending {
                drop(held);
                self.finish_split(visit.id, path)?;
                return Ok(None);
            }
            let covered = self.covers(path.last(), visit.id, bounds)?;
            if node.stamp != visit.stamp || node.retired || !covered {
                return Ok(None);
            }
            if node.level != visit.level {
                return Err(corrupt("a descent changed levels unexpectedly"));
            }
            if node.level == 0 {
                return Ok(Some((visit, path)));
            }
            let bounds_of: Vec<_> = node.entries.iter().map(|e| e.bounds).collect();
            let chosen = partition::choose(&bounds_of, bounds, node.level == 1)?;
            let child = node.entries.get_mut(chosen).ok_or_else(|| corrupt("the chosen child is missing"))?;
            let enlarged = child.bounds.union(bounds);
            let changed = enlarged != child.bounds;
            child.bounds = enlarged;
            let next = Visit { id: PageId(child.id), stamp: child.value, level: node.level.saturating_sub(1) };
            if changed {
                self.store(visit.id, &node)?;
            }
            path.push(visit);
            visit = next;
        }
    }

    /// Work moves upward when a parent must split first. The original
    /// child remains linked; the next descent finishes its posting. No
    /// recursion, and no chain of ancestor locks is held while helping.
    pub(super) fn finish_split(&self, mut id: PageId, mut path: Vec<Visit>) -> Result<()> {
        loop {
            let held = self.inner.locks.lock(id)?;
            let mut node = self.read(id)?;
            if node.retired {
                // Reclaimed since, so the caller descends again.
                return Ok(());
            }
            if !node.pending {
                if node.entries.len() < self.inner.capacity {
                    return Ok(());
                }
                node = self.split_node(id, node)?;
            }
            let root = self.root()?;
            if root.id == id {
                self.grow(id, &mut node)?;
                return Ok(());
            }
            let Some(parent) = path.pop() else {
                drop(held);
                path = self.ancestry(id, node.level)?;
                continue;
            };
            match self.post(id, &mut node, parent)? {
                Posted::Done => return Ok(()),
                Posted::Help(parent) => id = parent,
                Posted::Moved => {
                    drop(held);
                    path = self.ancestry(id, node.level)?;
                }
            }
        }
    }

    /// Splits leaf `id` though it is not full and posts the split, so a
    /// collapse of overflow rows finds room in the half that keeps their
    /// entry (`overflow/write.rs`). A split left unposted is posted. A leaf
    /// retired or of too few entries to split is left alone, and the
    /// caller searches again.
    pub(super) fn split_for_room(&self, id: PageId) -> Result<()> {
        {
            let _held = self.inner.locks.lock(id)?;
            let node = self.read(id)?;
            if node.retired || (!node.pending && node.entries.len() < super::MIN_CAPACITY) {
                return Ok(());
            }
            if !node.pending {
                self.split_node(id, node)?;
            }
        }
        self.finish_split(id, Vec::new())
    }

    pub(super) fn split_node(&self, id: PageId, mut node: Node) -> Result<Node> {
        let bounds: Vec<_> = node.entries.iter().map(|e| e.bounds).collect();
        let split = partition::split(&bounds)?;
        let entries: Vec<_> = split
            .order
            .iter()
            .map(|&at| node.entries.get(at).copied().ok_or_else(|| corrupt("a split entry is missing")))
            .collect::<Result<_>>()?;
        let (left, right) = entries.split_at_checked(split.at).ok_or_else(|| corrupt("a split position is past its entries"))?;
        let stamp = self.fresh_stamp()?;
        let (new, mut page) = self.inner.pool.new_page(self.inner.file)?;
        let overflowing = node.level == 0 && right.iter().any(Entry::overflowed);
        let right = Node {
            level: node.level,
            stamp: node.stamp,
            right: node.right,
            pending: false,
            retired: false,
            overflowing,
            entries: right.to_vec(),
        };
        *page = right.bytes()?;
        drop(page);
        node.entries = left.to_vec();
        node.stamp = stamp;
        node.right = Some(new);
        node.pending = true;
        if let Err(error) = self.store(id, &node) {
            // No link was published, so a failed free only leaks an
            // unreachable page. The insertion's own error is the one kept.
            let _ = self.inner.pool.free(self.inner.file, new);
            return Err(error);
        }
        self.inner.splits.fetch_add(1, Ordering::Relaxed);
        Ok(node)
    }

    fn grow(&self, id: PageId, node: &mut Node) -> Result<()> {
        let _meta = self.inner.locks.lock(self.inner.meta)?;
        let meta = self.meta_fields()?;
        if meta.root != id {
            return Ok(());
        }
        let level = node.level.checked_add(1).filter(|&n| n <= MAX_LEVEL).ok_or_else(|| corrupt("its height limit is exceeded"))?;
        let right_id = node.right.ok_or_else(|| corrupt("a pending split has no sibling"))?;
        let right = self.read(right_id)?;
        let (new, mut page) = self.inner.pool.new_page(self.inner.file)?;
        let mut root = Node::empty(meta.next, level);
        let empty = Bounds::point([0.0_f64; crate::spatial::DIMENSIONS])?;
        root.entries.push(Entry { bounds: node.bounds().unwrap_or(empty), id: id.0, value: node.stamp });
        root.entries.push(Entry { bounds: right.bounds().unwrap_or(empty), id: right_id.0, value: right.stamp });
        *page = root.bytes()?;
        drop(page);
        match self.inner.pool.write(self.inner.file, self.inner.meta) {
            Ok(mut metadata) => *metadata = meta_bytes(Meta { root: new, stamp: root.stamp, next: meta.next.saturating_add(1), ..meta }),
            Err(error) => {
                // No root link was published. Cleanup failure leaks a
                // page only; preserve the original publication error.
                let _ = self.inner.pool.free(self.inner.file, new);
                return Err(error);
            }
        }
        node.pending = false;
        self.store(id, node)
    }

    fn post(&self, id: PageId, node: &mut Node, mut parent: Visit) -> Result<Posted> {
        let mut visits = Visits::default();
        loop {
            visits.count(self, "its parent links contain a cycle")?;
            let _parent = self.inner.locks.lock(parent.id)?;
            let mut above = self.read(parent.id)?;
            if above.retired {
                return Ok(Posted::Moved);
            }
            if above.level != node.level.saturating_add(1) {
                return Err(corrupt("a split's parent is at the wrong level"));
            }
            let at = above.entries.iter().position(|e| e.id == id.0);
            if let Some(at) = at {
                let old = *above.entries.get(at).ok_or_else(|| corrupt("a parent's entry disappeared"))?;
                if old.value == node.stamp {
                    node.pending = false;
                    self.store(id, node)?;
                    return Ok(Posted::Done);
                }
                if above.pending || above.entries.len() >= self.inner.capacity {
                    return Ok(Posted::Help(parent.id));
                }
                let right_id = node.right.ok_or_else(|| corrupt("a split has no right sibling"))?;
                let right = self.read(right_id)?;
                *above.entries.get_mut(at).ok_or_else(|| corrupt("a parent's entry disappeared"))? =
                    Entry { bounds: node.bounds().unwrap_or(old.bounds), id: id.0, value: node.stamp };
                above.entries.push(Entry { bounds: right.bounds().unwrap_or(old.bounds), id: right_id.0, value: right.stamp });
                self.store(parent.id, &above)?;
                node.pending = false;
                self.store(id, node)?;
                return Ok(Posted::Done);
            }
            if above.stamp == parent.stamp {
                return Ok(Posted::Moved);
            }
            parent.id = above.right.ok_or_else(|| corrupt("a changed parent has no sibling"))?;
        }
    }

    /// A root may have grown after the writer remembered its path. Find
    /// its original child, not the geometrically cheapest parent. Posting
    /// elsewhere would make a reader of the original entry miss the split.
    /// Empty when `id` has become the root, the tree having shrunk to it.
    fn ancestry(&self, id: PageId, level: u8) -> Result<Vec<Visit>> {
        let root = self.root()?;
        if root.id == id {
            return Ok(Vec::new());
        }
        let mut stack = vec![(root, Vec::new())];
        let mut visits = Visits::default();
        while let Some((visit, path)) = stack.pop() {
            visits.count(self, "its parent search contains a cycle")?;
            let node = self.read(visit.id)?;
            if node.stamp != visit.stamp {
                let right = node.right.ok_or_else(|| corrupt("a changed ancestor has no sibling"))?;
                stack.push((Visit { id: right, ..visit }, path.clone()));
            }
            let mut below = path;
            below.push(Visit { stamp: node.stamp, ..visit });
            if node.level == level.saturating_add(1) {
                if node.entries.iter().any(|e| e.id == id.0) {
                    return Ok(below);
                }
            } else if node.level > level {
                for entry in &node.entries {
                    stack.push((Visit { id: PageId(entry.id), stamp: entry.value, level: node.level.saturating_sub(1) }, below.clone()));
                }
            }
        }
        Err(corrupt("a split node has no parent"))
    }
}

impl RTree {
    /// Whether `parent`'s entry for `child`, read with `child` locked,
    /// still covers `bounds`. A narrowing between enlarging it and locking
    /// `child` may have dropped them (`reclaim/narrow.rs`). Not if the
    /// entry moved in a split, which a new descent finds.
    pub(super) fn covers(&self, parent: Option<&Visit>, child: PageId, bounds: Bounds) -> Result<bool> {
        let Some(parent) = parent else { return Ok(true) };
        let above = self.read(parent.id)?;
        Ok(above.entries.iter().any(|e| e.id == child.0 && e.bounds.contains(bounds)))
    }
}

/// SQLCODE -910, as a count would reach the bit that marks rows held in
/// the overflow tree (`node.rs`).
pub(super) fn too_many() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an R-tree entry has too many references")
}

enum Posted {
    Done,
    Help(PageId),
    Moved,
}
