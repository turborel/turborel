//! \[EXTENSION\] Indexes built whole by a load (RULES.md D532). As a load
//! begins, the indexes of its table that are empty, but unique ones, have
//! their entries held back (`txn/undo/loading.rs`). The table's lock is
//! taken alone first, so no other transaction writes it until this one
//! ends. Its rows are not seen by others' readers, so none of them misses
//! an entry. A load is one INSERT of a batch of rows or more, or a bulk
//! copy's executions, its last ending it. As it ends, each index held back
//! is built whole from its entries, sorted (`Index::load`), if it is still
//! empty. Else, if a row went in by another way meanwhile, its entries are
//! inserted in their rows' order.
//!
//! A unique index is never held back, so a UNIQUE constraint is checked as
//! each row goes in. A table whose rows a trigger, a foreign key or an
//! assertion reads loads none, as `rows_checked` finds
//! (`integrity/inserted.rs`). Nor does a table of foreign keys loaded by
//! column (RULES.md D1235). So nothing reads an index held back before the
//! load ends.
//!
//! An entry held back is made long after its row was written, so the
//! thread's notes no longer hold its row's leaf. Each row's leaf is read
//! again as its entry is given, in the rows' order, one leaf after another
//! through one `Near`, and noted, so the entry's hint is its row's leaf
//! (RULES.md D500, D3716). The read decodes no column and, outside any
//! transaction, is noted as no read of the load's.

use std::sync::Arc;

use super::{Indexed, Together};
use crate::catalog::ConstraintKind::ForeignKey;
use crate::db::State;
use crate::engine::tree::hints;
use crate::error::Result;
use crate::index::Key;
use crate::params::Load;
use crate::storage::{Near, RowId, TableStorage};
use crate::txn::{LockMode, NO_TRANSACTION, Txn};

impl Indexed {
    /// Whether a load may hold back its entries. It may of an empty index
    /// that is not unique.
    fn loads(&self) -> bool {
        !self.desc.unique && self.index.holds_none()
    }
}

/// Holds back, for the load the rows of `together` are part of, the
/// entries of the indexes the load holds back. These are those of the load
/// under way into its table. Else, as the load begins, they are each index
/// that `loads`, with the table's lock taken alone first. It holds back
/// none if a load into another table is under way. A load that holds back
/// no index but writes groups takes no lock beyond its insert's, so loads
/// at once each write their own (RULES.md D1142).
///
/// # Errors
///
/// As `State::acquire` fails; SQLCODE -910 if the transaction's state is
/// poisoned.
pub(in crate::db::write) fn hold_back(st: &State, tx: &Txn, together: &mut Together<'_>) -> Result<()> {
    if let Some(held) = tx.held_back(together.table)? {
        together.grouped = grouped(tx, together)?;
        holding(together, &held);
        return Ok(());
    }
    let grouping = grouped(tx, together)?;
    // [DESIGN] RULES.md D1235. A table of foreign keys holds back none,
    // since a write to a table they reference reads its rows by them.
    let referencing = st.catalog.table(together.table).is_some_and(|d| d.constraints.iter().any(|c| matches!(c.kind, ForeignKey(_))));
    if referencing || !together.indexes.iter().any(Indexed::loads) {
        // [DESIGN] RULES.md D1142. Groups alone take no lock of their own,
        // so loads at once each write theirs. Else nothing is held back.
        together.grouped = grouping;
        if grouping.is_some() && !tx.begin_load(together.table, Vec::new(), grouping)? {
            ungrouped(tx, together);
        }
        return Ok(());
    }
    let begun = st.acquire(tx, together.table, LockMode::Exclusive).and_then(|()| {
        // This is found again under the lock, since no other transaction's row goes in then.
        together.grouped = grouping.map(|_| grouped(tx, together)).transpose()?.flatten();
        let held: Vec<_> = together.indexes.iter().filter(|ix| ix.loads()).map(|ix| Arc::clone(&ix.index)).collect();
        let begun = (!held.is_empty() || together.grouped.is_some()) && tx.begin_load(together.table, held.clone(), together.grouped)?;
        Ok(begun.then_some(held))
    });
    match begun {
        Ok(Some(held)) => holding(together, &held),
        Ok(None) => ungrouped(tx, together),
        Err(e) => {
            ungrouped(tx, together);
            return Err(e);
        }
    }
    Ok(())
}

/// How many of the rows of `together` a group takes, if its storage writes
/// the load's rows straight as groups (RULES.md D533), as the load begins
/// or goes on.
fn grouped(tx: &Txn, together: &Together<'_>) -> Result<Option<usize>> {
    let Some(loading) = together.storage.loading() else { return Ok(None) };
    let grouped = loading.begin_load(tx.id, together.qualifies)?;
    if grouped.is_none() {
        loading.end_load(tx.id);
    }
    Ok(grouped)
}

/// Sends the rows of `together` to its tree, not as groups.
fn ungrouped(tx: &Txn, together: &mut Together<'_>) {
    if let Some(loading) = together.storage.loading() {
        loading.end_load(tx.id);
    }
    together.grouped = None;
}

/// Marks the indexes of `together` that `held` holds back.
fn holding(together: &mut Together<'_>, held: &[Arc<dyn crate::index::Index>]) {
    for ix in &mut together.indexes {
        ix.held = held.iter().any(|h| std::ptr::addr_eq(Arc::as_ptr(h), Arc::as_ptr(&ix.index)));
    }
}

impl State {
    /// Ends the load under way in `tx`, if one is. This is done before a
    /// statement that is no part of it, or before the transaction's commit.
    ///
    /// # Errors
    ///
    /// As `end` fails.
    pub(crate) fn end_load(&self, tx: &Txn) -> Result<()> {
        if !tx.loads()? {
            return Ok(());
        }
        end(self, tx, Some(Load::Ending))
    }
}

/// Ends the load under way, if `load` ends it. Each index it held back is
/// built whole from its entries if it is still empty. Else it is given them
/// in their rows' order. Checkpoints wait meanwhile, so none writes an
/// index half built.
///
/// # Errors
///
/// As `Index::load` and `Index::insert_from` fail, and as reading the
/// entries back (`Txn::end_load`) fails.
pub(in crate::db) fn end(st: &State, tx: &Txn, load: Option<Load>) -> Result<()> {
    if !matches!(load, Some(Load::Alone | Load::Ending)) {
        return Ok(());
    }
    let _gate = st.tx.gate.enter();
    let storage = match tx.loading_table()? {
        Some(table) => Some(Arc::clone(st.storage_of(&table)?)),
        None => None,
    };
    if let Some(loading) = storage.as_ref().and_then(|s| s.loading()) {
        loading.end_load(tx.id);
    }
    tx.end_load(&mut |index, entries| {
        let mut near = Near::default();
        let mut hinted = entries.map(|entry: Result<(Key, RowId)>| -> Result<(Key, RowId)> {
            let (key, id) = entry?;
            if let Some(storage) = &storage {
                noted_leaf(&**storage, id, &mut near)?;
            }
            Ok((key, id))
        });
        if index.holds_none() {
            return index.load(&mut hinted, (&st.work, st.load_area()));
        }
        for entry in hinted {
            let (key, id) = entry?;
            index.insert_from(&key, id, false)?;
        }
        Ok(())
    })
}

/// \[DESIGN\] (RULES.md D3716) Notes the leaf row `id` of `storage` is in,
/// read through `near` with no column decoded, so the entry made of it
/// next takes it as its hint. An engine that keeps no leaves notes none.
///
/// # Errors
///
/// As the read fails.
fn noted_leaf(storage: &dyn TableStorage, id: RowId, near: &mut Near) -> Result<()> {
    storage.get_near(NO_TRANSACTION, id, Some(&[]), near)?;
    if let Some(leaf) = near.leaf() {
        hints::note(id, leaf);
    }
    Ok(())
}
