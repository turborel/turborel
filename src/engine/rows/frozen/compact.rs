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
//! A run merged is written as a load writes a group, an extent appended to
//! a segment of the table (`extents.rs`), so the segments of the groups it
//! replaced are removed whole once a checkpoint no longer names them. Only
//! groups committed before every snapshot are merged. Each row of the run
//! is kept with its id, and each entry of the tree over its range that is
//! committed at or before the cutoff is folded in, its row's newest state,
//! as a rewrite folds them. Every snapshot sees those commits, so each
//! sees every row as it did. Entries committed later stay in the tree and
//! mark the new group's shadow bits. A run is written column by column,
//! each column's values put as records and its chunks written before the
//! next column is read, so a merge holds one column of the run at a time.
//! The runs of one call are each encoded on a thread of their own, as
//! their groups are independent, then published one after another in row
//! id order, each in the place of its run. While a load is under way one
//! call merges one run, on the maintenance thread, so the merges follow
//! the load at its pace and take no processor its statements encode on.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::Entry;
use super::records::group_by_column;
use crate::disk::pager::PageId;
use crate::engine::columns::group::sink::Sink;
use crate::engine::columns::group::{Group, Pages, Placed, Summary};
use crate::engine::columns::prepared::Prepared;
use crate::engine::columns::scan::values;
use crate::engine::rows::RowTable;
use crate::engine::rows::corrupt;
use crate::engine::rows::options::Columns;
use crate::engine::rows::sealing::Sealing;
use crate::engine::rows::version::{Maker, Version};
use crate::error::Result;
use crate::storage::lanes::{Records, set_null};
use crate::storage::{Row, RowId};
use crate::txn::Timestamp;
use crate::value::DataType;

/// A run merged, the entry of its group, with its pages if on the table's,
/// if any row is left, and the tree's entries folded into it.
type Merged = (Option<(Arc<Entry>, Vec<PageId>)>, Vec<(RowId, Vec<u8>)>);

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

/// \[DESIGN\] (RULES.md D3854) The threads one call merges runs on. While
/// a load is under way it is one, the maintenance thread's own, so the
/// merges keep pace behind the load's statements and take none of the
/// processors they encode on, as the rolling merge of a log-structured
/// merge tree goes at the pace of its inserts (O'Neil et al. 1996). Once
/// no load is under way the runs left are merged on half the processors
/// the process may run on, leaving the other half to the statements
/// running beside them. They are asked of the system as the call begins,
/// a few files read beside a merge's work (`threads/processors.rs`).
fn degree(loading: bool) -> usize {
    if loading { 1 } else { crate::threads::asked().div_ceil(2).max(1) }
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
        let loading = self.frozen.loads.under_way();
        let runs = runs(&directory.groups, columns.group_rows, !loading);
        let runs: Vec<&[Arc<Entry>]> = runs.into_iter().take(degree(loading)).filter_map(|r| directory.groups.get(r)).collect();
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
        for (run, (_, (made, folded))) in runs.iter().zip(merged) {
            self.publish_entry((run, made), folded)?;
        }
        Ok(true)
    }

    /// The rows of the groups `run` and the tree's entries over their
    /// range committed at or before `cutoff`, written as one group, none
    /// if no row is left, and the entries folded in.
    ///
    /// \[DESIGN\] (RULES.md D3854) It is written column by column. Each
    /// column of the run is read of each group in turn, its chunks held
    /// for that group alone, its values put as records, and its chunks
    /// written before the next column is read (`records.rs`). So a merge
    /// holds one column's values and records, and the order columns'
    /// records, not every column of the run.
    fn merged(&self, run: &[Arc<Entry>], cutoff: Timestamp, columns: &Columns) -> Result<Merged> {
        let types = self.format.types();
        let (Some(first), Some(last)) = (run.first(), run.last()) else { return Ok((None, Vec::new())) };
        // Each row of the tree committed by the cutoff, in its newest state, none if deleted.
        let mut newest: BTreeMap<RowId, Option<Row>> = BTreeMap::new();
        let mut folded = Vec::new();
        for (id, bytes) in self.entries_between(first.summary.first, last.summary.last)? {
            let version = Version::parse(&bytes)?;
            let Maker::Committed(at) = version.maker else { continue };
            if at > cutoff {
                continue;
            }
            let row = if version.deleted { None } else { Some(self.decode(id, version.record, None)?) };
            newest.insert(id, row);
            folded.push((id, bytes));
        }
        let mut olds = Vec::with_capacity(run.len());
        let mut places: Vec<(RowId, Place)> = Vec::new();
        for (g, entry) in run.iter().enumerate() {
            let old = self.group_of(entry, None)?;
            let pages = self.pages_for(&old)?;
            let ids = old.row_ids(&pages)?;
            places.extend(ids.into_iter().enumerate().filter(|(_, id)| !newest.contains_key(id)).map(|(r, id)| (id, Place::Group(g, r))));
            olds.push((old, pages));
        }
        places.extend(newest.iter().filter(|(_, row)| row.is_some()).map(|(&id, _)| (id, Place::Tree)));
        places.sort_unstable_by_key(|&(id, _)| id);
        if places.is_empty() {
            return Ok((None, folded));
        }
        let ids: Vec<RowId> = places.iter().map(|&(id, _)| id).collect();
        let mut prepared = Prepared::default();
        let mut column = |c: usize| merged_column((c, types), (&olds, &places, &newest), &mut prepared);
        Ok((Some(self.merged_out(ids, &mut column, columns)?), folded))
    }

    /// \[DESIGN\] (RULES.md D3854) The group of `ids` and their columns'
    /// `records`, written as an extent appended to a segment of the table,
    /// as a load writes its groups (RULES.md D1146), or on the table's pages
    /// if it has no segments. So a merge writes no page of the table's file
    /// through the pool, and the segments of the groups it replaced are
    /// removed whole after the next checkpoint, once no group names them,
    /// the space they took given back to the file system.
    fn merged_out(
        &self,
        ids: Vec<RowId>,
        column: &mut dyn FnMut(usize) -> Result<Records>,
        columns: &Columns,
    ) -> Result<(Arc<Entry>, Vec<PageId>)> {
        let types = self.format.types();
        let (bloom, sketch) = (columns.bloom.places(), columns.sketch.places());
        let places = (&columns.order, bloom.as_slice(), sketch.as_slice());
        let Some((place, _)) = self.frozen.extents.placed() else {
            return self.made(group_by_column(&self.group_pages()?, types, ids, places, column)?);
        };
        let sink = Sink::new(place.hash())?;
        let mut group = group_by_column(&Pages { sink: Some(&sink), ..self.group_pages()? }, types, ids, places, column)?;
        let header = *group.header.first().ok_or_else(|| corrupt("a merged group has no header"))?;
        let extent = sink.finish((group.first, group.last, group.rows), header)?;
        let length = u64::try_from(extent.len()).unwrap_or(u64::MAX);
        let Some(segment) = self.take_segment((length, true))? else {
            return Err(corrupt("a table placed in segments gave none to a merge"));
        };
        let appended = segment.append(&extent);
        segment.give_back();
        let base = appended?;
        let summary = Summary { extent: Some(Placed { segment: segment.n, base, length }), ..Summary::of(&group, header)? };
        group.place = (segment.file, base);
        let entry = self.entry_in(summary, Some((Arc::clone(&segment), base)));
        self.headers.put(entry.header_key(), &entry.slot, &Arc::new(group));
        Ok((entry, Vec::new()))
    }
}

/// A run read, its groups with their pages, where each of its rows is,
/// and the tree's rows in their newest state.
type Sources<'a, 'p> = (&'a [(Arc<Group>, Pages<'p, Sealing>)], &'a [(RowId, Place)], &'a BTreeMap<RowId, Option<Row>>);

/// The records of column `c` of `types` of a run, its groups `olds` with
/// their pages, each row at its place in `places`, those of the tree in
/// their newest state `newest`. Each group is read with no chunk held of
/// the one before, as its chunks are its own.
fn merged_column(
    (c, types): (usize, &[DataType]),
    (olds, places, newest): Sources<'_, '_>,
    prepared: &mut Prepared,
) -> Result<Records> {
    let t = types.get(c).ok_or_else(|| corrupt("a merged column is not one of the table's"))?;
    let mut read = Vec::with_capacity(olds.len());
    for (old, pages) in olds {
        prepared.clear();
        read.push(values(old, (pages, &mut *prepared), (c, t), (0, old.rows))?);
    }
    let mut out = Records { bytes: Vec::new(), ends: Vec::with_capacity(places.len()), nulls: vec![0; places.len().div_ceil(8)] };
    for (n, (id, place)) in places.iter().enumerate() {
        let value = match *place {
            Place::Group(g, r) => read.get(g).and_then(|v| v.get(r)),
            Place::Tree => newest.get(id).and_then(Option::as_ref).and_then(|row| row.get(c)),
        };
        match value.filter(|v| !v.is_null()) {
            Some(v) => t.kind().encode_record_into(v, t, &mut out.bytes)?,
            None => set_null(&mut out.nulls, n),
        }
        out.ends.push(u32::try_from(out.bytes.len()).map_err(|_| corrupt("a merged column passes the octets a column holds"))?);
    }
    Ok(out)
}

/// Where a merged row's values are, the place of a group of the run and
/// its position there, or the tree's entry of its newest state.
#[derive(Clone, Copy)]
enum Place {
    Group(usize, usize),
    Tree,
}

#[cfg(test)]
mod tests;
