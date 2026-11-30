//! The changes a statement makes, noted in its effects as each is made.
//! They serve its constraints, its triggers' transition tables and its
//! delta table [ISO/IEC 9075-2:2023 §7.6 GR5] (RULES.md D174).

use super::{Effect, Effects};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::storage::{Row, RowId};

impl Effects<'_> {
    /// Records, for a delta table's statement, the row of `table` changed
    /// from `old` to `new`. A change of a table none may change is refused.
    fn noted(&self, table: &QualifiedName, old: Option<&Row>, new: Option<&Row>) -> Result<()> {
        if let Some((names, state)) = &self.restricted
            && names.contains(table)
        {
            return Err(crate::db::delta::restricted(table, *state));
        }
        self.delta.as_ref().map_or(Ok(()), |c| c.record(table, old, new))
    }

    /// \[DESIGN\] Records a row of `table` made `new` by increments reserved
    /// rather than written, as a row of the statement's delta table, whose
    /// reader shows none of the columns added to (RULES.md D849). Nothing
    /// else notes it, because the row is not written before its transaction
    /// commits.
    ///
    /// # Errors
    ///
    /// The spill area's.
    pub(in crate::db) fn reserved(&self, table: &QualifiedName, new: &Row) -> Result<()> {
        self.delta.as_ref().map_or(Ok(()), |c| c.record(table, None, Some(new)))
    }

    /// Notes row `id` of `table`, `row`, inserted. It is a transition of
    /// its state change, if a trigger may read it [ISO/IEC 9075-2:2023
    /// §15.11 GR5].
    ///
    /// # Errors
    ///
    /// The spill area's, and SQLCODE -918 if it cannot be reserved.
    pub(in crate::db) fn inserted(&mut self, table: &QualifiedName, id: RowId, row: &Row) -> Result<()> {
        self.noted(table, None, Some(row))?;
        if let Some(t) = &mut self.triggered {
            t.record(table, &[], &(id, Row::new(), row.clone()))?;
        }
        self.done.push(Effect::Inserted { table: table.clone(), id })
    }

    /// Notes row `id` of `table` updated from `old` to `new`, giving values
    /// to `columns`. It is a transition of its state change, if a trigger
    /// may read it [ISO/IEC 9075-2:2023 §15.14 GR8].
    ///
    /// # Errors
    ///
    /// As `inserted`.
    pub(in crate::db) fn updated(&mut self, table: &QualifiedName, id: RowId, (old, new): (Row, &Row), columns: &[usize]) -> Result<()> {
        self.noted(table, Some(&old), Some(new))?;
        if let Some(t) = &mut self.triggered {
            t.record(table, columns, &(id, old.clone(), new.clone()))?;
        }
        self.done.push(Effect::Updated { table: table.clone(), id, old, columns: columns.to_vec() })
    }

    /// \[EXTENSION\] Notes row `id` of the partition `from`, `old`, moved by
    /// an UPDATE giving values to `columns` to the partition `to`, as its
    /// row `moved`, `new` (RULES.md D155). It is deleted from one and
    /// inserted in the other, and each is checked so. To the tables both are
    /// partitions of, it is an update.
    ///
    /// # Errors
    ///
    /// As `inserted`.
    pub(in crate::db) fn moved(
        &mut self,
        (from, id, old): (&QualifiedName, RowId, Row),
        (to, moved, new): (&QualifiedName, RowId, &Row),
        columns: &[usize],
    ) -> Result<()> {
        // [EXTENSION] To a delta table it is one row updated (RULES.md D174).
        self.noted(to, Some(&old), Some(new))?;
        if let Some(t) = &mut self.triggered {
            t.record_moved((from, to), columns, (moved, &old, new))?;
        }
        self.moved_in.insert((to.clone(), moved));
        self.done.push(Effect::Deleted { table: from.clone(), id, old })?;
        self.done.push(Effect::Inserted { table: to.clone(), id: moved })
    }

    /// Whether row `id` of `table` is one it moved there.
    pub(in crate::db) fn moved_in(&self, table: &QualifiedName, id: RowId) -> bool {
        self.moved_in.contains(&(table.clone(), id))
    }

    /// Notes row `id` of `table`, `old`, deleted. It is a transition of its
    /// state change, if a trigger may read it [ISO/IEC 9075-2:2023 §15.8
    /// GR3].
    ///
    /// # Errors
    ///
    /// As `inserted`.
    pub(in crate::db) fn deleted(&mut self, table: &QualifiedName, id: RowId, old: Row) -> Result<()> {
        self.noted(table, Some(&old), None)?;
        if let Some(t) = &mut self.triggered {
            t.record(table, &[], &(id, old.clone(), Row::new()))?;
        }
        self.done.push(Effect::Deleted { table: table.clone(), id, old })
    }
}
