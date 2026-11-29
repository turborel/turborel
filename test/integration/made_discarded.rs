//! What a schema statement made, discarded when the statement fails after
//! making it, so no storage is left that no definition names.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use turborel::catalog::TableDesc;
use turborel::db::Database;
use turborel::engine::rows::ROW_STORE;
use turborel::error::Result;
use turborel::storage::{Row, RowId, Rows, StorageEngine, TableStorage};
use turborel::txn::TxId;

use crate::common::MemoryTable;

/// An engine of `MemoryTable`s that counts its tables made and not yet
/// discarded. It takes the row store's name, so it also keeps the tables
/// the database makes for itself. A test-local plug-in (RULES.md D6).
struct Counting(Arc<AtomicUsize>);

/// A table of `Counting`, which counts itself out once it is discarded.
struct CountedTable {
    rows: Arc<MemoryTable>,
    live: Arc<AtomicUsize>,
}

impl StorageEngine for Counting {
    fn name(&self) -> &'static str {
        ROW_STORE
    }
    fn create_table(&self, _: &TableDesc) -> Result<Box<dyn TableStorage>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(CountedTable { rows: Arc::new(MemoryTable::new()), live: Arc::clone(&self.0) }))
    }
}

impl TableStorage for CountedTable {
    fn insert(&self, tx: TxId, row: Row) -> Result<RowId> {
        self.rows.insert(tx, row)
    }
    fn update(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.rows.update(tx, id, row)
    }
    fn delete(&self, tx: TxId, id: RowId) -> Result<()> {
        self.rows.delete(tx, id)
    }
    fn restore(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.rows.restore(tx, id, row)
    }
    fn get(&self, tx: TxId, id: RowId) -> Result<Option<Row>> {
        self.rows.get(tx, id)
    }
    fn scan(self: Arc<Self>, tx: TxId, columns: &[usize]) -> Rows {
        Arc::clone(&self.rows).scan(tx, columns)
    }
    fn row_count(&self) -> usize {
        self.rows.row_count()
    }
    fn discard(&self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Verifies: [ISO/IEC 9075:1992 §11.34 GR2] [DESIGN] RULES.md D51: an
/// assertion created in a transaction that does not hold of the rows there
/// are fails, and the table of totals it would keep is discarded with it.
/// A regression test. Before, only a failure filling a table created WITH
/// DATA discarded what was made, so the totals' storage was left behind.
#[test]
fn a_failed_assertion_leaves_no_storage_11_34() {
    let live = Arc::new(AtomicUsize::new(0));
    let db = Database::new();
    db.register_engine(Box::new(Counting(Arc::clone(&live)))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (V INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (20)").unwrap();
    s.commit().unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 1, "T alone");
    assert!(s.run("CREATE ASSERTION SMALL CHECK ((SELECT SUM(V) FROM T) < 10)").is_err(), "20 is not below 10");
    assert_eq!(live.load(Ordering::SeqCst), 1, "the totals' table is discarded");
    s.run("CREATE ASSERTION LARGE CHECK ((SELECT SUM(V) FROM T) < 100)").unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 2, "one that holds keeps its totals");
}
