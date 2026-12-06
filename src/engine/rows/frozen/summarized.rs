//! \[DESIGN\] A table that holds groups, read for set functions its groups'
//! summaries answer (RULES.md D1181, `TableStorage::summarized`). It gives
//! the rows a scan by batch with no condition would give (`batches.rs`).
//! Each group the tree has no entry over is given whole by its summary.
//! That is its count of rows and, of each column asked for, its nulls, its
//! least and greatest values and their sum (RULES.md D4020), with none of
//! its values read. The directory is taken before the tree is read, as the
//! scan's is. A group whose shadow bits say the tree may have entries for
//! its rows is read by batch with the tree's entries over it, as the scan
//! reads it, and so is one that does not know the sum of a column of exact
//! numbers asked for, as its sum passed what 128 bits hold. Then come the
//! tree's entries outside every group's range. So each row the scan gives
//! is given once, by a summary or in a batch.

use std::sync::Arc;

use super::Directory;
use super::batches::Batched;
use super::counts::outside;
use crate::engine::columns::group::Summary;
use crate::engine::rows::RowTable;
use crate::engine::rows::mvcc::Read;
use crate::storage::{Piece, Pieces, Summarized};
use crate::txn::TxId;
use crate::value::DataType;

impl RowTable {
    /// The pieces `TableStorage::summarized` gives of the rows `tx` sees, of
    /// `columns`. None for a table that holds no group and freezes none.
    /// Nothing is read, nor the read noted, until the first is asked for.
    pub(in crate::engine::rows) fn summarized_of(self: Arc<Self>, tx: TxId, columns: &[usize]) -> Option<Pieces> {
        if !self.holds_groups() {
            return None;
        }
        let columns = columns.to_vec();
        let mut started: Option<Pieces> = None;
        Some(Box::new(std::iter::from_fn(move || started.get_or_insert_with(|| Arc::clone(&self).pieces(tx, &columns)).next())))
    }

    /// The pieces of the rows `tx` sees, of `columns`, the read noted first,
    /// as a scan's of those columns with no condition is (`rows/mvcc.rs`).
    fn pieces(self: Arc<Self>, tx: TxId, columns: &[usize]) -> Pieces {
        let opened = self.reader(tx).and_then(|reader| self.note_read(tx, || Read::scan(None, columns)).map(|()| reader));
        let (reader, directory) = match opened.and_then(|reader| self.directory_for(reader).map(|directory| (reader, directory))) {
            Ok(found) => found,
            Err(e) => return Box::new(std::iter::once(Err(e))),
        };
        let summed = summed_columns(self.format.types(), columns);
        let (whole, shadowed): (Vec<_>, Vec<_>) =
            directory.groups.iter().cloned().partition(|e| knows_sums(&e.summary, &summed) && self.shadow_ranges(e).is_empty());
        let summaries: Vec<Piece> = whole
            .iter()
            .map(|e| Piece::Whole { rows: u64::from(e.summary.rows), columns: columns.iter().map(|&c| of_column(&e.summary, c)).collect() })
            .collect();
        let part = Arc::new(Directory::part(&directory, shadowed));
        let rest = Batched::within(Arc::clone(&self), (reader, part), (columns.to_vec(), None), outside(&directory));
        Box::new(summaries.into_iter().map(Ok).chain(rest.map(|batch| batch.map(Piece::Batch))))
    }
}

/// Of `columns`, the places of those of exact numbers among `types`, whose
/// sums a group given whole must know.
fn summed_columns(types: &[DataType], columns: &[usize]) -> Vec<usize> {
    columns.iter().copied().filter(|&c| matches!(types.get(c), Some(DataType::Exact { .. }))).collect()
}

/// Whether `summary` knows the sum of each column at `summed`.
fn knows_sums(summary: &Summary, summed: &[usize]) -> bool {
    summed.iter().all(|&c| summary.columns.get(c).is_some_and(|o| o.sum.is_some()))
}

/// Of the column at `c` of a group of `summary`, given whole, what it is.
fn of_column(summary: &Summary, c: usize) -> Summarized {
    summary.columns.get(c).map_or(Summarized { nulls: 0, bounds: None, sum: None }, |o| Summarized {
        nulls: u64::from(o.nulls),
        bounds: o.bounds.clone(),
        sum: o.sum,
    })
}
