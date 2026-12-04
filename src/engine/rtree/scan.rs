//! \[DESIGN\] R-link traversal. A parent remembers the child's stamp. A
//! split gives the old node a new stamp and the new right node the old
//! stamp. Reading siblings stops at that remembered stamp, so a scan
//! neither misses moved entries nor also visits a sibling already queued
//! from the parent. A leaf is copied once under its buffer-pool latch.
//! A walk is pinned in the tree's epoch while it lives, so a node retired
//! by reclamation keeps its frozen entries for it (RULES.md D139). A
//! striped tree's scan reads only its stripe's entries, and the branches
//! that may hold them (`stripe.rs`, RULES.md D1573). An entry standing for
//! overflow rows gives each of them in turn, read from the overflow tree
//! as the scan reaches it (`overflow.rs`, RULES.md D2752), whose rows the
//! pin keeps until it ends. Whether a leaf holds such an entry is read
//! once as it is parsed, and a leaf of none is read by a loop that looks
//! for none (RULES.md D2894).

use std::sync::atomic::Ordering;

use super::node::{Entry, Node};
use super::overflow::Rows;
use super::{Pin, RTree, Stripe, Visit, Visits, corrupt};
use crate::disk::pager::PageId;
use crate::error::{Result, SqlError};
use crate::spatial::Bounds;
use crate::storage::RowId;

/// A streaming rectangle search. Memory holds one leaf's entries and a
/// depth-first stack of at most one node's children per level. No tree
/// latch is held between calls to `next`. Leaves are read into one
/// buffer, and branches into another, so a search allocates only as the
/// largest node it reads grows them.
pub struct Scan {
    walk: Walk,
    entries: Vec<Entry>,
    at: usize,
    /// Whether the leaf in `entries` holds an entry standing for overflow
    /// rows, so its entries are read by the loop that looks for them.
    overflowing: bool,
    /// The overflow rows of the entry read last and its rectangle, if it
    /// stands for some.
    rows: Option<(Bounds, Rows)>,
    failed: bool,
}

impl Scan {
    pub(super) fn new(tree: RTree, bounds: Option<Bounds>) -> Scan {
        Scan { walk: Walk::new(tree, bounds), entries: Vec::new(), at: 0, overflowing: false, rows: None, failed: false }
    }

    /// The next entry of the leaf in `entries` that the window and the
    /// stripe hold, the place moved past it.
    fn next_held(&mut self) -> Option<Entry> {
        let (window, stripe) = (self.walk.bounds, self.walk.tree.stripe());
        while let Some(&entry) = self.entries.get(self.at) {
            self.at = self.at.saturating_add(1);
            if held(window, stripe, entry.bounds) {
                return Some(entry);
            }
        }
        None
    }

    /// The next row of a leaf that holds an entry standing for overflow
    /// rows, each of those rows in turn, or none once the leaf is done.
    fn next_overflowing(&mut self) -> Option<Result<(Bounds, RowId)>> {
        loop {
            if let Some(row) = self.next_row() {
                return Some(row);
            }
            let entry = self.next_held()?;
            if !entry.overflowed() {
                return Some(Ok((entry.bounds, entry.id)));
            }
            match self.walk.tree.overflow_rows(&entry) {
                Ok(rows) => self.rows = Some((entry.bounds, rows)),
                Err(error) => return Some(Err(error)),
            }
        }
    }

    /// The next of the overflow rows being read, if any is left.
    fn next_row(&mut self) -> Option<Result<(Bounds, RowId)>> {
        let (bounds, rows) = self.rows.as_mut()?;
        let bounds = *bounds;
        let row = rows.next();
        if row.is_none() {
            self.rows = None;
        }
        row.map(|found| found.map(|(found_row, _)| (bounds, found_row)))
    }
}

impl Iterator for Scan {
    type Item = Result<(Bounds, RowId)>;

    /// A leaf of no entry standing for overflow rows is read by the loop
    /// here, which keeps the window, the stripe and its place in registers
    /// and returns each entry they hold from within it (RULES.md D2894).
    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        loop {
            if self.overflowing
                && let Some(found) = self.next_overflowing()
            {
                self.failed = found.is_err();
                return Some(found);
            } else if !self.overflowing {
                let (window, stripe) = (self.walk.bounds, self.walk.tree.stripe());
                let rest = self.entries.get(self.at..).unwrap_or_default();
                let found = rest.iter().position(|e| held(window, stripe, e.bounds));
                let entry = found.and_then(|at| rest.get(at)).copied();
                self.at = found.map_or(self.entries.len(), |at| self.at.saturating_add(at).saturating_add(1));
                if let Some(entry) = entry {
                    return Some(Ok((entry.bounds, entry.id)));
                }
            }
            match self.walk.leaf_into(&mut self.entries) {
                Ok(Some(overflowing)) => (self.at, self.overflowing) = (0, overflowing),
                Ok(None) => return None,
                Err(error) => {
                    self.failed = true;
                    return Some(Err(error));
                }
            }
        }
    }
}

/// Whether the window and the stripe of a scan hold `bounds`.
fn held(window: Option<Bounds>, stripe: Option<Stripe>, bounds: Bounds) -> bool {
    window.is_none_or(|b| b.intersects(bounds)) && stripe.is_none_or(|s| s.holds(bounds))
}

pub(super) struct Walk {
    tree: RTree,
    bounds: Option<Bounds>,
    stack: Vec<Visit>,
    error: Option<SqlError>,
    visits: Visits,
    /// The branch read last, its entries' allocation kept for the next.
    scratch: Node,
    _pin: Pin,
}

impl Walk {
    pub(super) fn new(tree: RTree, bounds: Option<Bounds>) -> Walk {
        let pin = tree.pin();
        let root = tree.root();
        let scratch = Node::empty(0, 0);
        let mut walk = Walk { tree, bounds, stack: Vec::new(), error: None, visits: Visits::default(), scratch, _pin: pin };
        match root {
            Ok(root) => walk.stack.push(root),
            Err(error) => walk.error = Some(error),
        }
        walk
    }

    pub(super) fn leaf(&mut self) -> Result<Option<(PageId, Node)>> {
        while let Some((id, node)) = self.node()? {
            if node.level == 0 {
                return Ok(Some((id, node)));
            }
        }
        Ok(None)
    }

    pub(super) fn node(&mut self) -> Result<Option<(PageId, Node)>> {
        let mut node = Node::empty(0, 0);
        Ok(self.visit_into(&mut node)?.map(|id| (id, node)))
    }

    /// The next leaf's entries, into `entries`, reusing both buffers, and
    /// whether one of them stands for overflow rows; none once the walk
    /// is done.
    pub(super) fn leaf_into(&mut self, entries: &mut Vec<Entry>) -> Result<Option<bool>> {
        let mut node = std::mem::replace(&mut self.scratch, Node::empty(0, 0));
        let mut found = None;
        while self.visit_into(&mut node)?.is_some() {
            if node.level == 0 {
                std::mem::swap(&mut node.entries, entries);
                found = Some(node.overflowing);
                #[cfg(test)]
                if node.overflowing {
                    OVERFLOWING_LEAVES.with(|n| n.set(n.get().saturating_add(1)));
                }
                break;
            }
        }
        self.scratch = node;
        Ok(found)
    }

    /// Reads the next node into `node`, queueing its split sibling and the
    /// children its bounds allow; its page, or none once the walk is done.
    fn visit_into(&mut self, node: &mut Node) -> Result<Option<PageId>> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        let Some(visit) = self.stack.pop() else { return Ok(None) };
        self.visits.count(&self.tree, "its links revisit more nodes than its file holds")?;
        self.tree.read_into(visit.id, node)?;
        if node.level != visit.level {
            return Err(corrupt("a child is not at the level its parent describes"));
        }
        if node.stamp != visit.stamp {
            let id = node.right.ok_or_else(|| corrupt("a split node has no right link"))?;
            self.stack.push(Visit { id, ..visit });
            self.tree.inner.right_moves.fetch_add(1, Ordering::Relaxed);
        }
        if node.level > 0 {
            let stripe = self.tree.stripe();
            for entry in node.entries.iter().rev() {
                if self.bounds.is_none_or(|b| b.intersects(entry.bounds)) && stripe.is_none_or(|s| s.meets(entry.bounds)) {
                    self.stack.push(Visit { id: PageId(entry.id), stamp: entry.value, level: node.level.saturating_sub(1) });
                }
            }
        }
        Ok(Some(visit.id))
    }
}

#[cfg(test)]
std::thread_local! {
    /// The leaves this thread's scans read by the loop that looks for
    /// overflow rows, for a test that a scan of none never does.
    static OVERFLOWING_LEAVES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The leaves this thread's scans read by the loop that looks for
/// overflow rows.
#[cfg(test)]
pub(super) fn overflowing_leaves() -> u64 {
    OVERFLOWING_LEAVES.with(std::cell::Cell::get)
}
