//! Unit tests of the hints of index entries an undo puts back (RULES.md
//! D3719, `undo/rehint.rs`).

use super::*;
use crate::engine::tree::hints;
use crate::storage::Near;

/// A table whose every row lies in leaf 77, as a read of it tells, and
/// that records its updates and reads.
struct Leafed(Calls);

impl TableStorage for Leafed {
    fn insert(&self, _tx: TxId, _row: Row) -> Result<RowId> {
        Ok(0)
    }
    fn update(&self, _tx: TxId, id: RowId, _row: Row) -> Result<()> {
        lock_builtin(&self.0).push(format!("update {id}"));
        Ok(())
    }
    fn delete(&self, _tx: TxId, _id: RowId) -> Result<()> {
        Ok(())
    }
    fn restore(&self, _tx: TxId, _id: RowId, _row: Row) -> Result<()> {
        Ok(())
    }
    fn get(&self, _tx: TxId, _id: RowId) -> Result<Option<Row>> {
        Ok(None)
    }
    fn get_near(&self, _tx: TxId, id: RowId, _columns: Option<&[usize]>, near: &mut Near) -> Result<Option<Row>> {
        lock_builtin(&self.0).push(format!("read {id}"));
        near.leaf = Some((77, 0));
        Ok(None)
    }
    fn scan(self: Arc<Self>, _tx: TxId, _columns: &[usize]) -> Rows {
        Box::new(std::iter::empty())
    }
    fn row_count(&self) -> usize {
        0
    }
}

/// An index that records the leaf noted for each row it inserts or gives
/// a hint.
struct Hinted(Calls);

impl Index for Hinted {
    fn insert(&self, _key: Key, row: RowId) -> Result<()> {
        lock_builtin(&self.0).push(format!("insert {row} noted {:?}", hints::noted(row)));
        Ok(())
    }
    fn rehint(&self, _key: &Key, row: RowId) -> Result<()> {
        lock_builtin(&self.0).push(format!("rehint {row} at {:?}", hints::leaf_of(row)));
        Ok(())
    }
    fn remove(&self, _key: &Key, _row: RowId) -> Result<()> {
        Ok(())
    }
    fn rows(&self, _key: &Key) -> Result<Vec<RowId>> {
        Ok(Vec::new())
    }
    fn estimate(&self, _probe: &Probe) -> Option<usize> {
        None
    }
    fn search(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Entries {
        Box::new(std::iter::empty())
    }
}

/// Verifies: [DESIGN] RULES.md D3719. An entry removed with its row's
/// update is put back before the update is undone, with no hint though
/// the thread noted another table's row of its id. Once the row is put
/// back, it is read where it lies and the entry takes that leaf.
/// Regression test (R-TEST-7). Without the fix the entry took the stray
/// note as its hint, and never its row's leaf.
#[test]
fn an_entry_put_back_takes_its_rows_leaf_once_the_row_is_back() {
    let calls = Calls::default();
    let name = QualifiedName { auth: "A".into(), ident: "T".into() };
    let storage: Arc<dyn TableStorage> = Arc::new(Leafed(Arc::clone(&calls)));
    let index: Arc<dyn Index> = Arc::new(Hinted(Arc::clone(&calls)));
    hints::note(5, 3);
    let row = vec![Value::Char("x".into())];
    let entries = vec![
        UndoEntry::Updated { table: name.clone(), storage, id: 5, old: row.clone() },
        UndoEntry::IndexRemoved { table: name, index, key: Key(row), id: 5 },
    ];
    assert!(apply_undo(9, entries).is_empty());
    let none = format!("{:?}", Some(hints::NO_LEAF));
    let expected = [format!("insert 5 noted {none}"), "update 5".into(), "read 5".into(), "rehint 5 at Some(77)".into()];
    assert_eq!(*lock_builtin(&calls), expected);
}
