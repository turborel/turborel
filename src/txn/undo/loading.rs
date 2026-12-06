//! \[EXTENSION\] A load's index entries held back (RULES.md D532). Of each
//! index of a table that is empty as a load into it begins, under the
//! table's lock held alone, the entries its rows give are not inserted as
//! they go in but kept, as the undo entries that would take them out, from
//! the load's mark in the transaction's undo log on. As the load ends they
//! are read back and the index is built whole from them (`Index::load`),
//! or inserted in their rows' order if it is no longer empty. A statement
//! or savepoint undone back past the load's mark undoes the load. Its
//! entries go with the undo entries taken, and it is forgotten
//! (`UndoLog::take_from`).

use std::sync::Arc;

use super::{UndoEntry, entry_of};
use crate::catalog::QualifiedName;
use crate::engine::tree::hints::NO_LEAF;
use crate::error::Result;
use crate::index::{Index, Key};
use crate::spill::SpillList;
use crate::storage::RowId;
use crate::txn::Txn;

/// A load under way.
pub(crate) struct Loading {
    /// The table it is into.
    table: QualifiedName,
    /// The place in the undo log its entries begin at.
    pub(super) mark: usize,
    /// The indexes whose entries it holds back.
    indexes: Vec<Arc<dyn Index>>,
    /// The rows of a group, if its rows go straight to groups (RULES.md
    /// D533).
    grouped: Option<usize>,
    /// The leaves its rows went into.
    leaves: LoadLeaves,
}

/// \[DESIGN\] (RULES.md D3716) The leaves a load's rows went into, as runs,
/// each the first row of a run of rows written into one leaf and that
/// leaf. The rows of a load are written in their ids' order, so a run is
/// kept a leaf, not a row, and the entries held back, given in their rows'
/// order as the load ends, find their rows' leaves by a cursor moving
/// forward, with no read of the table.
#[derive(Default)]
pub(crate) struct LoadLeaves {
    runs: Vec<(RowId, u64)>,
    at: usize,
}

impl LoadLeaves {
    /// Adds rows `ids`, each written into the leaf of `leaves` in turn,
    /// `NO_LEAF` for one in no leaf.
    fn push(&mut self, ids: &[RowId], leaves: &[u64]) {
        for (&id, &leaf) in ids.iter().zip(leaves) {
            if self.runs.last().is_none_or(|&(_, last)| last != leaf) {
                self.runs.push((id, leaf));
            }
        }
    }

    /// The leaf row `id` went into, if it went into one.
    pub(crate) fn leaf_of(&mut self, id: RowId) -> Option<u64> {
        let runs = &self.runs;
        // A row before the cursor's run is found again by a search, as an
        // index's entries begin again from the load's first row.
        if runs.get(self.at).is_none_or(|&(first, _)| first > id) {
            self.at = runs.partition_point(|&(first, _)| first <= id).checked_sub(1)?;
        }
        while runs.get(self.at.saturating_add(1)).is_some_and(|&(first, _)| first <= id) {
            self.at = self.at.saturating_add(1);
        }
        runs.get(self.at).map(|&(_, leaf)| leaf).filter(|&leaf| leaf != NO_LEAF)
    }
}

/// What ends a load. It is called with each index held back and its
/// entries, in their rows' order.
pub(crate) type Ending<'a> = &'a mut dyn FnMut(&Arc<dyn Index>, &mut dyn Iterator<Item = Result<(Key, RowId)>>) -> Result<()>;

impl super::UndoLog {
    /// Whether a load is under way.
    pub(crate) fn loads(&self) -> bool {
        self.loading.is_some()
    }
}

impl Txn {
    /// Whether a load is under way in it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn loads(&self) -> Result<bool> {
        Ok(self.state()?.undo.loads())
    }

    /// Begins a load into `table`, unless one is under way, and returns
    /// whether it began. It holds back the entries of `indexes` from here
    /// on. Its rows go straight to groups of `grouped` rows if that is
    /// given.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn begin_load(&self, table: &QualifiedName, indexes: Vec<Arc<dyn Index>>, grouped: Option<usize>) -> Result<bool> {
        let mut st = self.state()?;
        if st.undo.loading.is_some() {
            return Ok(false);
        }
        let mark = st.undo.mark();
        st.undo.loading = Some(Loading { table: table.clone(), mark, indexes, grouped, leaves: LoadLeaves::default() });
        Ok(true)
    }

    /// The rows of a group, if a load under way writes its rows straight
    /// to groups (RULES.md D533).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn load_rows(&self) -> Result<Option<usize>> {
        Ok(self.state()?.undo.loading.as_ref().and_then(|l| l.grouped))
    }

    /// Notes that rows `ids` of a load under way went into `leaves`, each
    /// row's in turn (RULES.md D3716).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn load_wrote(&self, ids: &[RowId], leaves: &[u64]) -> Result<()> {
        if let Some(loading) = self.state()?.undo.loading.as_mut() {
            loading.leaves.push(ids, leaves);
        }
        Ok(())
    }

    /// The leaves the rows of a load under way went into, taken from it,
    /// none if no load is under way.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn load_leaves(&self) -> Result<LoadLeaves> {
        Ok(self.state()?.undo.loading.as_mut().map(|l| std::mem::take(&mut l.leaves)).unwrap_or_default())
    }

    /// The table a load under way is into, if one is.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn loading_table(&self) -> Result<Option<QualifiedName>> {
        Ok(self.state()?.undo.loading.as_ref().map(|l| l.table.clone()))
    }

    /// The indexes whose entries a load into `table` holds back, if one is
    /// under way. None if none is, or if one into another table is.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned.
    pub(crate) fn held_back(&self, table: &QualifiedName) -> Result<Option<Vec<Arc<dyn Index>>>> {
        let st = self.state()?;
        Ok(st.undo.loading.as_ref().filter(|l| l.table == *table).map(|l| l.indexes.clone()))
    }

    /// Ends the load under way, if one is. It calls `ending` with each
    /// index it held back and its entries, read back from the undo log,
    /// which keeps them. The load is forgotten only once its entries are
    /// read back. So one whose entries cannot be read is still under way,
    /// and its indexes are still held back, not left missing its rows.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the transaction's state is poisoned. The spill
    /// area's error if reading the entries back fails. Otherwise any
    /// error `ending` returns.
    pub(crate) fn end_load(&self, ending: Ending<'_>) -> Result<()> {
        let (indexes, mut tail, targets, types) = {
            let mut st = self.state()?;
            let Some(mark) = st.undo.loading.as_ref().map(|l| l.mark) else { return Ok(()) };
            let (targets, types) = (st.undo.targets.clone(), st.undo.list.space().types.clone());
            let decode = |record: &[u8]| entry_of((&targets, &types), record);
            let tail = st.undo.list.take_from(mark, &decode)?;
            let indexes = st.undo.loading.take().map(|l| l.indexes).unwrap_or_default();
            (indexes, tail, targets, types)
        };
        let decode = |record: &[u8]| entry_of((&targets, &types), record);
        let ended = indexes.iter().try_for_each(|index| ending(index, &mut held_entries(&mut tail, index, &decode)));
        self.state()?.undo.list.append(tail);
        ended
    }
}

/// The entries of `index` among the undo entries of `tail`, in order. Its
/// segments are read back, or copied, one at a time.
fn held_entries<'a>(
    tail: &'a mut SpillList<UndoEntry>,
    index: &'a Arc<dyn Index>,
    decode: &'a (impl Fn(&[u8]) -> Result<UndoEntry> + Sync),
) -> impl Iterator<Item = Result<(Key, RowId)>> + 'a {
    let (segments, mut at) = (tail.segments(), 0_usize);
    let mut read = Vec::new().into_iter();
    std::iter::from_fn(move || {
        loop {
            if let Some(entry) = read.next() {
                return Some(Ok(entry));
            }
            if at >= segments {
                return None;
            }
            let segment = tail.segment(at, decode);
            at = at.saturating_add(1);
            match segment {
                Ok(entries) => read = entries.into_iter().filter_map(|e| of(index, e)).flatten().collect::<Vec<_>>().into_iter(),
                Err(e) => return Some(Err(e)),
            }
        }
    })
}

/// The entries `entry` holds of `index`, if it is an index's of rows
/// inserted together.
fn of(index: &Arc<dyn Index>, entry: UndoEntry) -> Option<Vec<(Key, RowId)>> {
    match entry {
        UndoEntry::IndexInsertedRows { index: of, entries, .. } => {
            std::ptr::addr_eq(Arc::as_ptr(&of), Arc::as_ptr(index)).then_some(entries)
        }
        UndoEntry::Inserted { .. }
        | UndoEntry::Deleted { .. }
        | UndoEntry::Updated { .. }
        | UndoEntry::IndexInserted { .. }
        | UndoEntry::IndexRemoved { .. }
        | UndoEntry::IndexRetired { .. }
        | UndoEntry::Escrowed { .. }
        | UndoEntry::Folded { .. } => None,
    }
}
