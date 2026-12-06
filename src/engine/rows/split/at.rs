//! \[DESIGN\] (RULES.md D1508) A row table's scan split where another
//! member of its replica group split its own. Row ids are logged, so they
//! name the same rows on every member, and morsel n reads the ids from cut
//! n - 1, or 0, up to cut n, as on the member that cut them. The groups of
//! frozen rows are each member's own, so a group may straddle a cut here.
//! A morsel then reads each group its ids touch and keeps of it only the
//! rows of its ids, by rows and batches alike (`frozen/batches.rs`). Its
//! tree's rows are read by the morsel's ids, and its zones judged as a
//! split judges them, once for all its morsels.

use std::sync::Arc;

use super::{RowSplit, RowTable};
use crate::engine::rows::frozen::Directory;
use crate::error::Result;
use crate::storage::{Conjunction, RowId, Rows};
use crate::txn::TxId;

impl RowTable {
    /// The rows `tx` sees, `columns` decoded, of only those `condition`
    /// matches if given, split at `cuts`. It is none if the cuts do not
    /// ascend from past 0, as no split cuts them so.
    ///
    /// # Errors
    ///
    /// As the reader, the read's note or the directory fail.
    pub(in crate::engine::rows) fn split_at_of(
        self: Arc<Self>,
        tx: TxId,
        (columns, condition): (&[usize], Option<Conjunction>),
        cuts: &[RowId],
    ) -> Result<Option<RowSplit>> {
        if !ascending(cuts) {
            return Ok(None);
        }
        self.split_by(tx, (columns, condition), |_, _| (cuts.to_vec(), true)).map(Some)
    }
}

/// Whether `cuts` ascend, each past the one before, the first past 0.
fn ascending(cuts: &[RowId]) -> bool {
    let mut last = 0;
    cuts.iter().all(|&cut| {
        let past = cut > last;
        last = cut;
        past
    })
}

/// Whether `id` is of `range`, a morsel's ids from its first up to, not
/// including, its end, if it has one.
pub(in crate::engine::rows) fn inside(id: RowId, (first, end): (RowId, Option<RowId>)) -> bool {
    id >= first && end.is_none_or(|end| id < end)
}

/// The part of `directory` that holds each group whose ids `range`
/// touches, those that straddle its bounds too.
pub(super) fn part_touching(directory: &Arc<Directory>, range: (RowId, Option<RowId>)) -> Arc<Directory> {
    let groups = directory.groups.get(touching(&directory.groups, super::ids_of, range)).unwrap_or_default();
    Arc::new(Directory::part(directory, groups.to_vec()))
}

/// (RULES.md D3851) Where the spans whose ids `range` touches lie in
/// `spans`, those that straddle its bounds too, as `within` finds them,
/// by two binary searches of spans in row id order and disjoint.
pub(super) fn touching<T>(spans: &[T], ids: impl Fn(&T) -> (RowId, RowId), (first, end): (RowId, Option<RowId>)) -> std::ops::Range<usize> {
    let from = spans.partition_point(|s| ids(s).1 < first);
    let to = end.map_or(spans.len(), |end| spans.partition_point(|s| ids(s).0 < end));
    from..to.max(from)
}

/// `rows`, those of ids outside `range` left out. An error passes.
pub(super) fn clipped(rows: Rows, range: (RowId, Option<RowId>)) -> Rows {
    Box::new(rows.filter(move |row| match row {
        Ok((id, _)) => inside(*id, range),
        Err(_) => true,
    }))
}

// Its unit tests are the frozen rows' (`frozen/tests/cut.rs`), whose
// tables they read.
