//! \[DESIGN\] A packed load's duplicated rectangles (RULES.md D2752). The
//! entries reach the leaves in the order of their X sort, where identical
//! rectangles lie together, as they sort by their centres and then their
//! corners' bits. A run of more of them than the overflow threshold goes
//! to a new generation of the overflow tree, and one entry standing for
//! its rows takes its place, as an insert would leave it. A run held in
//! memory is folded in place. A spilled one is read through with at most
//! the threshold and one more of its entries held.

use std::collections::VecDeque;
use std::iter::Peekable;

use super::super::RTree;
use super::super::node::{Entry, OVERFLOWED};
use super::super::overflow::key;
use super::super::write::too_many;
use crate::engine::tree::BLinkTree;
use crate::error::Result;
use crate::spatial::Bounds;

/// The generations a load has made, whose rows go if it fails.
pub(super) type Made = Vec<(Bounds, u64)>;

/// Writes `rows` of `bounds` to a new generation of `tree`'s overflow
/// tree, noted in `made`, and gives the entry standing for them.
fn overflowed(tree: &RTree, bounds: Bounds, rows: &mut dyn Iterator<Item = Result<Entry>>, made: &mut Made) -> Result<Entry> {
    let overflow: std::sync::Arc<BLinkTree> = tree.overflow_made()?;
    let generation = super::super::overflow::generation(&overflow)?;
    made.push((bounds, generation));
    let mut count = 0_u64;
    for entry in rows {
        let entry = entry?;
        overflow.insert(&key(bounds, generation, entry.id), &entry.value.to_be_bytes())?;
        count = count.checked_add(1).filter(|n| n & OVERFLOWED == 0).ok_or_else(too_many)?;
    }
    Ok(Entry { bounds, id: generation, value: OVERFLOWED | count })
}

/// Folds each run of `entries`, in their X order, longer than `tree`'s
/// overflow threshold into one entry standing for its rows.
///
/// # Errors
///
/// Storage errors. The generations made so far are in `made`.
pub(super) fn fold_held(tree: &RTree, entries: &mut Vec<Entry>, made: &mut Made) -> Result<()> {
    let threshold = tree.overflow_threshold();
    let mut folded = Vec::new();
    let mut start = 0_usize;
    for run in entries.chunk_by(|a, b| a.bounds == b.bounds) {
        if run.len() > threshold
            && let Some(first) = run.first()
        {
            let entry = overflowed(tree, first.bounds, &mut run.iter().copied().map(Ok), made)?;
            folded.push((start, entry));
        }
        start = start.saturating_add(run.len());
    }
    if folded.is_empty() {
        return Ok(());
    }
    for (at, entry) in folded {
        if let Some(kept) = entries.get_mut(at) {
            *kept = entry;
        }
    }
    entries.dedup_by(|next, kept| kept.overflowed() && next.bounds == kept.bounds);
    Ok(())
}

/// The entries of a spilled load, in their X order, each run longer than
/// the overflow threshold made one entry standing for its rows.
pub(super) struct Folded<I: Iterator<Item = Result<Entry>>> {
    tree: RTree,
    entries: Peekable<I>,
    run: VecDeque<Entry>,
    threshold: usize,
    /// The generations made so far.
    pub(super) made: Made,
}

impl<I: Iterator<Item = Result<Entry>>> Folded<I> {
    pub(super) fn new(tree: &RTree, entries: I) -> Folded<I> {
        Folded {
            tree: tree.clone(),
            entries: entries.peekable(),
            run: VecDeque::new(),
            threshold: tree.overflow_threshold(),
            made: Vec::new(),
        }
    }

    /// The next entry of the run of `bounds`, if it goes on.
    fn same(&mut self, bounds: Bounds) -> Option<Result<Entry>> {
        self.entries.next_if(|next| next.as_ref().is_ok_and(|n| n.bounds == bounds))
    }
}

impl<I: Iterator<Item = Result<Entry>>> Iterator for Folded<I> {
    type Item = Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(entry) = self.run.pop_front() {
            return Some(Ok(entry));
        }
        let first = match self.entries.next()? {
            Ok(first) => first,
            Err(error) => return Some(Err(error)),
        };
        self.run.push_back(first);
        while self.run.len() <= self.threshold {
            match self.same(first.bounds) {
                Some(Ok(entry)) => self.run.push_back(entry),
                Some(Err(error)) => return Some(Err(error)),
                None => return self.run.pop_front().map(Ok),
            }
        }
        let held: Vec<Entry> = self.run.drain(..).collect();
        let tree = self.tree.clone();
        let mut made = std::mem::take(&mut self.made);
        let entry = {
            let mut rest = std::iter::from_fn(|| self.same(first.bounds));
            let mut rows = held.into_iter().map(Ok).chain(&mut rest);
            overflowed(&tree, first.bounds, &mut rows, &mut made)
        };
        self.made = made;
        Some(entry)
    }
}
