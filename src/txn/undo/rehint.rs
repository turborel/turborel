//! \[DESIGN\] (RULES.md D3719) The hints of index entries an undo puts
//! back. An entry removed with its row's change is inserted again before
//! that change is undone, newest first, so the thread holds no note of
//! the row's leaf then, or one of another table's row of the same id. The
//! entry goes in with no hint, and once every entry is undone, each row
//! put back is read where it now lies and its entry takes that leaf.

use std::collections::HashMap;
use std::sync::Arc;

use super::UndoEntry;
use crate::catalog::QualifiedName;
use crate::engine::tree::hints;
use crate::error::Result;
use crate::index::{Index, Key};
use crate::storage::{Near, RowId, TableStorage};
use crate::txn::{NO_TRANSACTION, UndoFailure};

/// The entries an undo inserted again, each of its table, index, key and
/// row, whose hints wait until the rows are put back.
pub(super) type Reinserted = Vec<(QualifiedName, Arc<dyn Index>, Key, RowId)>;

/// The storage of each table whose rows `entries` change, by name, if
/// any of them removed an index entry, else none, so an undo of a row
/// store's changes, which removes none, pays only a pass over them.
pub(super) fn storages_of(entries: &[UndoEntry]) -> HashMap<QualifiedName, Arc<dyn TableStorage>> {
    let mut storages = HashMap::new();
    if !entries.iter().any(|entry| matches!(entry, UndoEntry::IndexRemoved { .. })) {
        return storages;
    }
    for entry in entries {
        if let UndoEntry::Inserted { table, storage, .. }
        | UndoEntry::Deleted { table, storage, .. }
        | UndoEntry::Updated { table, storage, .. } = entry
        {
            storages.entry(table.clone()).or_insert_with(|| Arc::clone(storage));
        }
    }
    storages
}

/// Inserts the entry of row `id` under `key` into `index` again, with no
/// hint, as no note of its row's leaf can be trusted yet.
///
/// # Errors
///
/// As the insert fails.
pub(super) fn reinserted(index: &dyn Index, key: &Key, id: RowId) -> Result<()> {
    hints::note(id, hints::NO_LEAF);
    index.insert(key.clone(), id)
}

/// Gives each entry of `reinserted` the leaf its row now lies in, read
/// through its table's storage of `storages`, and adds to `failures` each
/// index that failed. An engine that keeps no leaves, or a row not there,
/// leaves its entry as it is.
pub(super) fn rehinted(storages: &HashMap<QualifiedName, Arc<dyn TableStorage>>, reinserted: Reinserted, failures: &mut Vec<UndoFailure>) {
    for (table, index, key, id) in reinserted {
        let Some(storage) = storages.get(&table) else { continue };
        let mut near = Near::default();
        // A read that fails leaves the entry as it went in, with no hint.
        if storage.get_near(NO_TRANSACTION, id, Some(&[]), &mut near).is_err() {
            continue;
        }
        let Some(leaf) = near.leaf() else { continue };
        hints::note(id, leaf);
        if let Err(error) = index.rehint(&key, id) {
            failures.push(UndoFailure { table: Some(table), error, rows: false });
        }
    }
}
