//! The counters of a B-link tree, and what it tells of its reads' misses,
//! for the heuristics above it (RULES.md D30).

use std::sync::atomic::{AtomicU64, Ordering};

use super::BLinkTree;
use crate::sync::Summed;

/// \[DESIGN\] Stripes of a counter every read or write may move.
const STRIPES: usize = 16;

/// The counters of a tree, for the heuristics above it (RULES.md D30).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TreeCounts {
    /// Nodes split.
    pub splits: u64,
    /// Of those, the splits of a root. Each grew the tree a level.
    pub root_splits: u64,
    /// Links followed to a right neighbour, by readers and writers. Each
    /// means a node had split, or been taken out, since its parent was read.
    pub right_moves: u64,
    /// Leaves emptied, or merged into their right neighbour, and taken out
    /// of the tree (`reclaim.rs`).
    pub unlinked: u64,
    /// Of those, the leaves whose entries moved into their right neighbour
    /// first (`merge.rs`).
    pub merged: u64,
    /// Reads of a table's row the leaf noted for it answered, with no
    /// descent (`hints.rs`).
    pub hinted: u64,
    /// \[DESIGN\] (RULES.md D3718) Of those, the reads a leaf right of the
    /// one noted answered, the row moved right by a split since.
    pub hint_moved: u64,
    /// Reads of a row through an index entry whose hint could not answer,
    /// which descended.
    pub hint_missed: u64,
    /// Reads of a row through an index entry with no hint, which descended.
    pub hint_absent: u64,
    /// Entries written into the rightmost leaf with no descent.
    pub edge_writes: u64,
    /// Leaves split early as writers waited for them.
    pub contention_splits: u64,
}

/// \[DESIGN\] (RULES.md D3718) What a table's tree counted of its reads by
/// hints, as its storage tells them.
impl From<TreeCounts> for crate::storage::HintCounts {
    fn from(c: TreeCounts) -> crate::storage::HintCounts {
        crate::storage::HintCounts { found: c.hinted, moved: c.hint_moved, missed: c.hint_missed, absent: c.hint_absent }
    }
}

/// Counters that reads and writes of one tree move on every thread are
/// kept by stripe (`Summed`), as the pool's tallies are
/// (`disk/buffer/tally.rs`), so the threads moving them seldom share a
/// cache line.
pub(super) struct Counters {
    pub(super) splits: AtomicU64,
    pub(super) root_splits: AtomicU64,
    pub(super) right_moves: AtomicU64,
    pub(super) unlinked: AtomicU64,
    pub(super) merged: AtomicU64,
    pub(super) hinted: Summed,
    pub(super) hint_moved: Summed,
    pub(super) hint_missed: Summed,
    pub(super) hint_absent: Summed,
    pub(super) edge_writes: Summed,
    pub(super) contention_splits: AtomicU64,
}

impl Default for Counters {
    fn default() -> Counters {
        Counters {
            splits: AtomicU64::default(),
            root_splits: AtomicU64::default(),
            right_moves: AtomicU64::default(),
            unlinked: AtomicU64::default(),
            merged: AtomicU64::default(),
            hinted: Summed::new(STRIPES),
            hint_moved: Summed::new(STRIPES),
            hint_missed: Summed::new(STRIPES),
            hint_absent: Summed::new(STRIPES),
            edge_writes: Summed::new(STRIPES),
            contention_splits: AtomicU64::default(),
        }
    }
}

/// Adds 1 to `counter`; it would wrap only after 2^64.
pub(super) fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

impl BLinkTree {
    /// The pages its lookups by key read that the pool missed, per lookup,
    /// at most 1, once at least `least` are counted.
    pub fn missed_share(&self, least: u64) -> Option<f64> {
        self.tally.missed_share(least)
    }

    /// The pages its lookups by key read that the pool missed, per lookup,
    /// once at least `least` are counted.
    pub fn missed_pages(&self, least: u64) -> Option<f64> {
        self.tally.missed_per_lookup(least)
    }

    /// The share of its file's pages in use the pool has no frames for, or
    /// 0 if the pool has as many frames as the file has pages.
    pub fn unheld_share(&self) -> f64 {
        let pages = |n: u64| crate::stats::parts::count(n);
        let used = pages(self.pool.pages_in_use(self.file).unwrap_or(0));
        let frames = pages(u64::try_from(self.pool.frames()).unwrap_or(u64::MAX));
        if used > frames { 1.0_f64 - frames / used } else { 0.0_f64 }
    }

    /// The counters now.
    pub fn counts(&self) -> TreeCounts {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let c = &self.counters;
        TreeCounts {
            splits: get(&c.splits),
            root_splits: get(&c.root_splits),
            right_moves: get(&c.right_moves),
            unlinked: get(&c.unlinked),
            merged: get(&c.merged),
            hinted: c.hinted.sum(),
            hint_moved: c.hint_moved.sum(),
            hint_missed: c.hint_missed.sum(),
            hint_absent: c.hint_absent.sum(),
            edge_writes: c.edge_writes.sum(),
            contention_splits: get(&c.contention_splits),
        }
    }
}
