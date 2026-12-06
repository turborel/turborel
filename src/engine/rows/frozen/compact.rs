//! \[DESIGN\] Runs of small groups merged into groups of the full size
//! (RULES.md D3854). A load writes a group of each batch it is sent, and a
//! client that sends batches smaller than COLUMNSTORE.GROUP_ROWS leaves the
//! table in groups of that size. Each group a scan reads costs its header,
//! its zones and a morsel's share, so a table of many small groups reads
//! slower than one of the same rows in full groups, and its directory is
//! larger.
//!
//! So the maintenance thread merges each run of neighbouring groups, each
//! smaller than the full size and all of them together no larger, into one
//! group, as the levels of a log-structured merge tree merge their runs
//! into fewer and larger ones (O'Neil, Cheng, Gawlick and O'Neil, "The
//! Log-Structured Merge-Tree", Acta Informatica 1996), and as a column
//! store freezes its rows into blocks of a fixed size, each compressed on
//! its own (Lang, Mühlbauer, Funke, Boncz, Neumann and Kemper, "Data
//! Blocks", SIGMOD 2016). A run is merged once it can grow no further,
//! the next group committed and not joining it, or once it ends the
//! directory and no load is under way, so the groups a load is still
//! adding are not merged again and again as it goes.
//!
//! A run merged is written again as a group is (`rewrite.rs`). Only
//! groups committed before every snapshot are merged. Each row of the run
//! is kept with its id, and each entry of the tree over its range that is
//! committed at or before the cutoff is folded in, its row's newest state,
//! as a rewrite folds them. Every snapshot sees those commits, so each
//! sees every row as it did. Entries committed later stay in the tree and
//! mark the new group's shadow bits. The runs of one call are each encoded
//! on a thread of their own, as their groups are independent, then
//! published one after another in row id order, each in the place of its
//! run.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::Entry;
use super::freeze::ordered;
use crate::engine::columns::group::Group;
use crate::engine::columns::scan::rows;
use crate::engine::rows::RowTable;
use crate::engine::rows::options::Columns;
use crate::engine::rows::version::{Maker, Version};
use crate::error::Result;
use crate::storage::{Row, RowId};
use crate::txn::Timestamp;

/// A run merged, its group if any row is left, and the tree's entries
/// folded into it.
type Merged = (Option<Group>, Vec<(RowId, Vec<u8>)>);

/// The runs of `groups` to merge, each a range of their places. A group
/// joins a run if it is committed before every snapshot and holds fewer
/// than `most` rows, and the run's rows stay at most `most`. A run is
/// given if it holds two groups or more and can grow no further, a
/// committed group after it that did not join it, or ends the directory
/// while `quiet`, no load under way.
pub(super) fn runs(groups: &[Arc<Entry>], most: u32, quiet: bool) -> Vec<Range<usize>> {
    let small = |e: &Arc<Entry>| e.stamp() == 0 && e.summary.rows < most;
    let mut found = Vec::new();
    let mut at = 0;
    while at < groups.len() {
        let mut end = at;
        let mut rows = 0_u32;
        while let Some(e) = groups.get(end).filter(|e| small(e)) {
            let Some(more) = rows.checked_add(e.summary.rows).filter(|&r| r <= most) else { break };
            rows = more;
            end = end.saturating_add(1);
        }
        let full = groups.get(end).is_some_and(|e| e.stamp() == 0);
        let last = end == groups.len() && quiet;
        if end.saturating_sub(at) >= 2 && (full || last) {
            found.push(at..end);
        }
        at = end.max(at.saturating_add(1));
    }
    found
}

/// \[DESIGN\] The threads one call merges runs on, half the processors
/// online, so the merges of a load's groups leave the other half to the
/// statements running beside them.
fn degree() -> usize {
    crate::threads::online().div_ceil(2).max(1)
}

impl RowTable {
    /// Whether a run of small groups is due to be merged.
    pub(super) fn compaction_wanted(&self, columns: &Columns) -> bool {
        self.groups().is_ok_and(|d| !runs(&d.groups, columns.group_rows, !self.frozen.loads.under_way()).is_empty())
    }

    /// Merges the runs of small groups due, up to as many as it merges
    /// at once, folding in the tree's entries committed at or before
    /// `cutoff`. Gives whether it merged any.
    pub(super) fn compact_due(&self, columns: &Columns, cutoff: Timestamp) -> Result<bool> {
        let directory = self.groups()?;
        let runs = runs(&directory.groups, columns.group_rows, !self.frozen.loads.under_way());
        let runs: Vec<&[Arc<Entry>]> = runs.into_iter().take(degree()).filter_map(|r| directory.groups.get(r)).collect();
        if runs.is_empty() {
            return Ok(false);
        }
        let next = AtomicUsize::new(0);
        let merge = || {
            let mut made = Vec::new();
            while let Some(run) = runs.get(next.fetch_add(1, Ordering::AcqRel)) {
                made.push(self.merged(run, cutoff, columns).map(|m| (run.first().map(|e| e.summary.first), m)));
            }
            made
        };
        let mut merged = crate::threads::on_threads("compact", runs.len(), &merge)?.into_iter().flatten().collect::<Result<Vec<_>>>()?;
        merged.sort_by_key(|(first, _)| *first);
        for (run, (_, (group, folded))) in runs.iter().zip(merged) {
            self.publish((run, group), folded)?;
        }
        Ok(true)
    }

    /// The rows of the groups `run` and the tree's entries over their
    /// range committed at or before `cutoff`, written as one group, none
    /// if no row is left, and the entries folded in.
    fn merged(&self, run: &[Arc<Entry>], cutoff: Timestamp, columns: &Columns) -> Result<Merged> {
        let types = self.format.types();
        let all: Vec<usize> = (0..types.len()).collect();
        let mut kept: BTreeMap<RowId, Option<Row>> = BTreeMap::new();
        for entry in run {
            let old = self.group_of(entry, None)?;
            let pages = self.pages_for(&old)?;
            let ids = old.row_ids(&pages)?;
            kept.extend(ids.into_iter().zip(rows(&old, &pages, types, &all, (0, old.rows))?.into_iter().map(Some)));
        }
        let (Some(first), Some(last)) = (run.first(), run.last()) else { return Ok((None, Vec::new())) };
        let mut folded = Vec::new();
        for (id, bytes) in self.entries_between(first.summary.first, last.summary.last)? {
            let version = Version::parse(&bytes)?;
            let Maker::Committed(at) = version.maker else { continue };
            if at > cutoff {
                continue;
            }
            let row = if version.deleted { None } else { Some(self.decode(id, version.record, None)?) };
            kept.insert(id, row);
            folded.push((id, bytes));
        }
        let (ids, rows) = ordered(&columns.order, kept.into_iter().filter_map(|(id, row)| row.map(|r| (id, r))).collect());
        let (order, bloom, sketch) = (columns.order.places(), columns.bloom.places(), columns.sketch.places());
        let places = (order.as_slice(), bloom.as_slice(), sketch.as_slice());
        let group = if ids.is_empty() { None } else { Some(Group::write(&self.group_pages()?, types, (&ids, &rows), places)?) };
        Ok((group, folded))
    }
}

#[cfg(test)]
mod tests;
