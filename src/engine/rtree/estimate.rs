//! \[DESIGN\] Bounded cardinality estimates for broad spatial probes. Root
//! branches are sampled across their full range, and then one child is
//! chosen per level. Sampled leaf matches are weighted by the fanout of
//! each branch, and an entry standing for overflow rows by the rows it
//! names (RULES.md D2752). These statistics choose a plan. They never prune rows or
//! certify a query result.

use super::node::{Entry, Node};
use super::{RTree, Visit};
use crate::disk::pager::PageId;
use crate::spatial::Bounds;

/// Planning samples a fixed number of paths regardless of result size.
/// The page budget permits ordinary trees up to four levels; deeper or
/// concurrently split paths can decline without lengthening planning.
const SAMPLES: usize = 64;
/// The most pages an estimate reads.
const PAGES: usize = 256;

impl RTree {
    /// About how many entries intersect `bounds`, from a sample of paths.
    /// None if the sample meets a split, a wrong level or its page budget.
    pub(crate) fn estimated_matches(&self, bounds: Bounds) -> Option<usize> {
        let _pin = self.pin();
        let visit = self.root().ok()?;
        let mut sample = Sampling { tree: self, bounds, pages: PAGES };
        let root = sample.node(visit)?;
        if root.level == 0 {
            return Some(sample.matches(&root));
        }
        if root.entries.is_empty() {
            return Some(0);
        }
        let mut total = 0_u128;
        for ordinal in 0..SAMPLES {
            // Evenly spread starting branches avoid sampling just one
            // spatial corner when a broad query exceeds the exact count.
            let at = ordinal.checked_mul(root.entries.len())?.checked_div(SAMPLES)?;
            let entry = *root.entries.get(at)?;
            let weight = u128::try_from(root.entries.len()).ok()?;
            total = total.checked_add(sample.path(entry, root.level, weight, u64::try_from(ordinal).ok()?)?)?;
        }
        usize::try_from(total.checked_div(u128::try_from(SAMPLES).ok()?)?).ok()
    }
}

struct Sampling<'a> {
    tree: &'a RTree,
    bounds: Bounds,
    pages: usize,
}

impl Sampling<'_> {
    fn node(&mut self, visit: Visit) -> Option<Node> {
        self.pages = self.pages.checked_sub(1)?;
        let node = self.tree.read(visit.id).ok()?;
        // Following an unfinished split could exceed the sample budget or
        // change its sampling weight. Ordinary search handles those siblings;
        // statistics may simply decline and leave the planner its fallback.
        (node.level == visit.level && node.stamp == visit.stamp && !node.pending).then_some(node)
    }

    /// The rows of a leaf's entries that meet the bounds, an entry
    /// standing for overflow rows counted as the rows it says it stands
    /// for (`overflow.rs`), with no read of them.
    fn matches(&self, node: &Node) -> usize {
        let rows = node.entries.iter().filter(|entry| self.bounds.intersects(entry.bounds)).map(Entry::rows);
        usize::try_from(rows.fold(0_u64, u64::saturating_add)).unwrap_or(usize::MAX)
    }

    fn path(&mut self, mut entry: Entry, mut level: u8, mut weight: u128, sample: u64) -> Option<u128> {
        loop {
            if !self.bounds.intersects(entry.bounds) {
                return Some(0);
            }
            let visit = Visit { id: PageId(entry.id), stamp: entry.value, level: level.checked_sub(1)? };
            let node = self.node(visit)?;
            if node.level == 0 {
                return weight.checked_mul(u128::try_from(self.matches(&node)).ok()?);
            }
            if node.entries.is_empty() {
                return Some(0);
            }
            let count = u64::try_from(node.entries.len()).ok()?;
            // XXH3-64 of the sample's number and the page's (RULES.md D460).
            let at = usize::try_from(crate::hash::xxhash::Words::new(0).pair(sample, visit.id.0).checked_rem(count)?).ok()?;
            entry = *node.entries.get(at)?;
            weight = weight.checked_mul(u128::from(count))?;
            level = node.level;
        }
    }
}

#[cfg(test)]
mod tests;
