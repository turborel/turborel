//! \[EXTENSION\] (RULES.md D3784) The entries a statement writes of a
//! UNIQUE constraint held over the ranges of a spanning database
//! (`alter/entries.rs`), in its own transaction, as a global index of a
//! partitioned table is written with its rows (RULES.md D157). As the
//! statement ends, the entries of the keys its rows left go first, each
//! only if it names the row that left it. Then the constraint's check of
//! each row it wrote enters the row's key: if an entry of the key names
//! the row, nothing is done; if none is found, one naming it is inserted,
//! on the range holding the key; and if one names another row that still
//! holds the key, the row is a duplicate [ISO/IEC 9075:1992 §11.7 GR2]. An
//! entry naming a row that no longer holds its key, one TRUNCATE left, is
//! replaced. A key with a null is never entered, as it is a duplicate of
//! none [X3.135-1986 §6.4 GR2].
//!
//! The reads are checked at commit at every isolation level, as a
//! constraint's are, and an entry is read where it lies, so two
//! transactions entering one key on two ranges both read the one range
//! holding it, and one of them is refused as it commits. A deferred
//! constraint enters its rows when it is checked, before its transaction
//! prepares.

use std::ops::ControlFlow;

use crate::catalog::{QualifiedName, TableDesc};
use crate::db::State;
use crate::db::alter::entries::{entries_name, entry_columns, global_uniques};
use crate::db::integrity::gather::assigned;
use crate::db::integrity::references::same_value;
use crate::error::{Code, Result, SqlError};
use crate::index::Key;
use crate::storage::{Row, RowId, project};
use crate::txn::Txn;
use crate::value::Value;

/// \[EXTENSION\] The entries of a UNIQUE constraint of a table, and what
/// makes an entry of a row: its name, the columns of a row it holds, and
/// how many of them are the key.
pub(in crate::db) struct Entries {
    /// The entries table.
    pub(in crate::db) name: QualifiedName,
    /// The constraint, which a duplicate's failure names.
    constraint: QualifiedName,
    /// The columns of a row of the constrained table an entry holds.
    columns: Vec<usize>,
    /// How many of them are the constraint's.
    keyed: usize,
}

impl Entries {
    /// The entries of constraint `name` of `desc` in `st`'s catalog, if it
    /// is held over ranges.
    pub(in crate::db) fn of(st: &State, desc: &TableDesc, name: &QualifiedName) -> Option<Entries> {
        let (c, columns) = global_uniques(desc).into_iter().find(|(c, _)| c.name == *name)?;
        let entries = entries_name(desc.span, &c.name);
        st.catalog.table(&entries)?;
        Some(Entries { name: entries, constraint: c.name.clone(), columns: entry_columns(desc, columns), keyed: columns.len() })
    }

    /// The entry of `row`, none if its key has a null.
    fn entry(&self, row: &Row) -> Option<Row> {
        project(row, &self.columns).filter(|e| !e.iter().take(self.keyed).any(Value::is_null))
    }

    /// The entries of `key` in transaction `tx`, wherever they lie, each
    /// with its id.
    fn found(&self, st: &State, tx: &Txn, key: &[Value]) -> Result<Vec<(RowId, Row)>> {
        let at: Vec<usize> = (0..self.keyed).collect();
        let mut found = Vec::new();
        st.each_row_with(tx, &self.name, (&at, key), &mut |id, row| {
            found.push((id, row));
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(found)
    }

    /// Whether `entry` names the row whose entry is `ours`.
    fn names(&self, entry: &Row, ours: &Row) -> bool {
        let (theirs, mine) = (entry.get(self.keyed..).unwrap_or_default(), ours.get(self.keyed..).unwrap_or_default());
        theirs.len() == mine.len() && theirs.iter().zip(mine).all(|(a, b)| same_value(a, b))
    }

    /// \[EXTENSION\] Enters row `id` of `desc` as transaction `tx` sees it,
    /// if it is there.
    ///
    /// # Errors
    ///
    /// SQLCODE -201, SQLSTATE 23000, if another row holds its key; the
    /// reads' and writes'.
    pub(in crate::db) fn enter(&self, (st, tx): (&State, &Txn), desc: &TableDesc, id: RowId) -> Result<()> {
        let Some(row) = st.row_at(tx, &desc.name, id)? else { return Ok(()) };
        let Some(ours) = self.entry(&row) else { return Ok(()) };
        let key = ours.get(..self.keyed).unwrap_or_default();
        for (at, entry) in self.found(st, tx, key)? {
            if self.names(&entry, &ours) {
                return Ok(());
            }
            if self.still_held(st, tx, desc, (&entry, key))? {
                // A duplicate fails as on one database, whatever range
                // holds the other row (RULES.md D186).
                let duplicate = super::duplicated(desc, &self.constraint, self.columns.get(..self.keyed).unwrap_or_default());
                return Err(SqlError::new(Code::Constraint, duplicate).with_detail(super::held_by_another(&Key(key.to_vec()))));
            }
            st.delete_row(tx, &self.name, at)?;
        }
        st.insert_row(tx, &self.name, &ours).map(drop)
    }

    /// Whether the row of `desc` an entry names still holds `key`, read
    /// by its primary key where it lies.
    fn still_held(&self, st: &State, tx: &Txn, desc: &TableDesc, (entry, key): (&Row, &[Value])) -> Result<bool> {
        let primary = desc.primary_key().unwrap_or_default();
        let values: Row =
            primary.iter().filter_map(|p| self.columns.iter().position(|c| c == p).and_then(|at| entry.get(at)).cloned()).collect();
        let mut held = false;
        st.each_row_with(tx, &desc.name, (primary, &values), &mut |_, row| {
            held = project(&row, self.columns.get(..self.keyed).unwrap_or_default())
                .is_some_and(|k| k.len() == key.len() && k.iter().zip(key).all(|(a, b)| same_value(a, b)));
            Ok(ControlFlow::Break(()))
        })?;
        Ok(held)
    }

    /// \[EXTENSION\] Takes away the entry of `old`, a row of `desc` a
    /// statement deleted or changed, if it names it.
    ///
    /// # Errors
    ///
    /// The reads' and writes'.
    fn leave(&self, (st, tx): (&State, &Txn), old: &Row) -> Result<()> {
        let Some(ours) = self.entry(old) else { return Ok(()) };
        for (at, entry) in self.found(st, tx, ours.get(..self.keyed).unwrap_or_default())? {
            if self.names(&entry, &ours) {
                st.delete_row(tx, &self.name, at)?;
            }
        }
        Ok(())
    }
}

impl State {
    /// \[EXTENSION\] Takes away the entries of `old`, a row of `table` a
    /// statement deleted, or changed giving values to `columns`, of each
    /// UNIQUE constraint held over ranges whose key or primary key it gave
    /// values to (RULES.md D3784).
    ///
    /// # Errors
    ///
    /// The reads' and writes'.
    pub(in crate::db) fn entries_left(&self, tx: &Txn, (table, old, columns): (&QualifiedName, &Row, Option<&[usize]>)) -> Result<()> {
        let Some(desc) = self.catalog.table(table).filter(|d| d.span != 0) else { return Ok(()) };
        for (c, keyed) in global_uniques(desc) {
            let Some(entries) = Entries::of(self, desc, &c.name) else { continue };
            if assigned(&entry_columns(desc, keyed), columns) {
                entries.leave((self, tx), old)?;
            }
        }
        Ok(())
    }
}
