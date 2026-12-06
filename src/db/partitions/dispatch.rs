//! \[EXTENSION\] The rows a global index names, read from their partitions
//! (RULES.md D157). This is a storage of the partitioned table that holds
//! no rows of its own. Its every row id is a partition's id and a row's id
//! in it (`global::packed`). So an index scan of a global index, and a
//! key's check through it, read each row from the partition it names. A
//! row of a partition no longer in the tree is none. Its rows are written
//! to its partitions, never through it.

use std::collections::HashMap;
use std::sync::Arc;

use super::super::{State, api};
use super::global::unpacked;
use crate::catalog::QualifiedName;
use crate::engine::tree::hints;
use crate::error::Result;
use crate::storage::{Condition, Conjunction, DEFAULT_FETCH_COST, Newest, Row, RowId, Rows, TableStorage};
use crate::txn::{Timestamp, TxId};

/// The partitions holding rows of a partitioned table, by their ids.
pub(crate) struct Dispatched {
    leaves: HashMap<u64, Arc<dyn TableStorage>>,
}

impl Dispatched {
    /// The partitions of `table` in `st`'s tree.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a partition's storage is not open. It is refused,
    /// because its rows would else read as none.
    pub(crate) fn of(st: &State, table: &QualifiedName) -> Result<Dispatched> {
        let p = st.catalog.partitioning();
        let mut leaves = HashMap::new();
        for leaf in p.leaves(table) {
            if let Some(of) = p.of(&leaf) {
                leaves.insert(of.id, Arc::clone(st.storage_of(&leaf)?));
            }
        }
        Ok(Dispatched { leaves })
    }

    /// The storage of the partition `id` names, if in the tree, and the
    /// row's id in it. \[DESIGN\] (RULES.md D3719) What a read of the
    /// global index noted of the packed id, its entry's hint, is noted of
    /// the row's id, so the partition's read of the row starts at its leaf.
    pub(crate) fn leaf(&self, id: RowId) -> Option<(&Arc<dyn TableStorage>, RowId)> {
        let (partition, row) = unpacked(id);
        if let Some(hint) = hints::noted(id) {
            hints::note(row, hint);
        }
        self.leaves.get(&partition).map(|s| (s, row))
    }
}

/// The error of a write through the partitioned table's rows.
fn written<T>() -> Result<T> {
    Err(api("[DESIGN] a partitioned table's rows are written to its partitions".to_owned()))
}

impl TableStorage for Dispatched {
    fn insert(&self, _tx: TxId, _row: Row) -> Result<RowId> {
        written()
    }
    fn update(&self, _tx: TxId, _id: RowId, _row: Row) -> Result<()> {
        written()
    }
    fn delete(&self, _tx: TxId, _id: RowId) -> Result<()> {
        written()
    }
    fn restore(&self, _tx: TxId, _id: RowId, _row: Row) -> Result<()> {
        written()
    }
    fn get(&self, tx: TxId, id: RowId) -> Result<Option<Row>> {
        self.leaf(id).map_or(Ok(None), |(s, row)| s.get(tx, row))
    }
    fn get_columns(&self, tx: TxId, id: RowId, columns: &[usize]) -> Result<Option<Row>> {
        self.leaf(id).map_or(Ok(None), |(s, row)| s.get_columns(tx, row, columns))
    }
    /// None, as its rows are its partitions', each read through them.
    fn scan(self: Arc<Self>, _tx: TxId, _columns: &[usize]) -> Rows {
        Box::new(std::iter::empty())
    }
    fn row_count(&self) -> usize {
        self.leaves.values().map(|s| s.row_count()).fold(0, usize::saturating_add)
    }
    /// Told to each partition, as any of them may hold the rows read.
    fn read_by_condition(&self, tx: TxId, condition: &Condition) -> Result<()> {
        self.leaves.values().try_for_each(|s| s.read_by_condition(tx, condition))
    }
    /// Told to each partition, as of `read_by_condition`.
    fn read_by_conjunction(&self, tx: TxId, columns: &[usize], conjunction: &Conjunction) -> Result<()> {
        self.leaves.values().try_for_each(|s| s.read_by_conjunction(tx, columns, conjunction))
    }
    fn newest(&self, tx: TxId, id: RowId) -> Result<Newest> {
        self.leaf(id).map_or_else(|| Ok(Newest::of(None)), |(s, row)| s.newest(tx, row))
    }
    fn newest_writer(&self, tx: TxId, id: RowId) -> Result<(Option<TxId>, Timestamp)> {
        self.leaf(id).map_or(Ok((None, 0)), |(s, row)| s.newest_writer(tx, row))
    }
    fn fetch_cost(&self, columns: usize) -> f64 {
        self.leaves.values().next().map_or(DEFAULT_FETCH_COST, |s| s.fetch_cost(columns))
    }
}

// Unit tests of rows read from the partition their id names, and of writes refused.
#[cfg(test)]
mod tests;
