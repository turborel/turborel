//! Tables damaged by a failed undo (RULES.md D19), and their repair. A
//! transaction a statement of which could not be undone can only roll
//! back. Damage blocks checkpoints, so the last one and the log can repair
//! a table's rows, by opening the database again. Damage to the index
//! entries alone is repaired at once, the indexes built again from the rows.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use turborel::catalog::{IndexDesc, QualifiedName, TableDesc};
use turborel::db::{Database, OpenOptions, Opened};
use turborel::error::{Code, Result, fail};
use turborel::index::{BTreeMethod, Entries, Index, IndexMethod, Key, KeyOrder, Probe};
use turborel::settings::Kind;
use turborel::storage::{Rebuild, Row, RowId, Rows, StorageEngine, TableOption, TableStorage};
use turborel::threads::JobPolicy;
use turborel::txn::{Concurrency, TxCapabilities, TxId, Undo};
use turborel::value::{CompOp, DataType, Decimal, Value};

use crate::common::{Kept, MemoryTable, Scratch, after_crash, exec, rows};

/// An engine whose `delete`, by which the coordinator undoes an insert,
/// fails while `failing` is set.
struct Flaky {
    failing: Arc<AtomicBool>,
}

struct FlakyTable {
    rows: MemoryTable,
    failing: Arc<AtomicBool>,
}

impl StorageEngine for Flaky {
    fn name(&self) -> &'static str {
        "flaky"
    }
    fn create_table(&self, _: &TableDesc) -> Result<Box<dyn TableStorage>> {
        Ok(Box::new(FlakyTable { rows: MemoryTable::new(), failing: Arc::clone(&self.failing) }))
    }
}

impl TableStorage for FlakyTable {
    fn insert(&self, tx: TxId, row: Row) -> Result<RowId> {
        self.rows.insert(tx, row)
    }
    fn update(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.rows.update(tx, id, row)
    }
    fn delete(&self, tx: TxId, id: RowId) -> Result<()> {
        if self.failing.load(Ordering::SeqCst) {
            return fail(Code::Io, "told to fail");
        }
        self.rows.delete(tx, id)
    }
    fn restore(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.rows.restore(tx, id, row)
    }
    fn get(&self, tx: TxId, id: RowId) -> Result<Option<Row>> {
        self.rows.get(tx, id)
    }
    fn scan(self: Arc<Self>, _: TxId, _: &[usize]) -> Rows {
        self.rows.live_rows()
    }
    fn row_count(&self) -> usize {
        self.rows.row_count()
    }
    fn capabilities(&self) -> TxCapabilities {
        TxCapabilities { undo: Undo::Log, concurrency: Concurrency::Coordinator, ..TxCapabilities::default() }
    }
}

/// The built-in ordered index method, named "flaky", whose indexes'
/// `remove`, by which the coordinator undoes an entry, fails while
/// `failing` is set. It declares an option, FLAKY.FILL, and keeps the
/// options of each index it is asked to make, in `made`.
struct FlakyIndexes {
    inner: BTreeMethod,
    failing: Arc<AtomicBool>,
    made: Arc<Mutex<Vec<String>>>,
}

/// The name of the option "flaky" declares.
const FILL: &str = "FLAKY.FILL";

struct FlakyIndex {
    inner: Arc<dyn Index>,
    failing: Arc<AtomicBool>,
}

impl IndexMethod for FlakyIndexes {
    fn name(&self) -> &'static str {
        "flaky"
    }
    fn supports(&self, op: CompOp) -> bool {
        self.inner.supports(op)
    }
    fn ordered(&self) -> bool {
        self.inner.ordered()
    }
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>> {
        Ok(Box::new(FlakyIndex { inner: Arc::from(self.inner.create(columns)?), failing: Arc::clone(&self.failing) }))
    }
    fn index_options(&self) -> Vec<TableOption> {
        let fill = Value::Exact(Decimal::new(90, 0));
        vec![TableOption::new((FILL, Kind::Integer { min: 10, max: 100 }, fill), Rebuild::Yes, "How full.")]
    }
    fn create_on(&self, columns: &[DataType], (_, index): (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
        let options: Vec<String> = index.options.iter().map(|(name, value)| format!("{name}={value}")).collect();
        self.made.lock().unwrap().push(options.join(","));
        self.create(columns)
    }
}

impl Index for FlakyIndex {
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        self.inner.insert(key, row)
    }
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        if self.failing.load(Ordering::SeqCst) {
            return fail(Code::Io, "told to fail");
        }
        self.inner.remove(key, row)
    }
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        self.inner.rows(key)
    }
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        self.inner.estimate(probe)
    }
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Entries {
        Arc::clone(&self.inner).search(probe, order)
    }
}

/// The name of the damaged table, X.U.
fn table_u() -> QualifiedName {
    QualifiedName { auth: "X".into(), ident: "U".into() }
}

/// Verifies: [X3.135-1986 §7.3 GR3b i]; [DESIGN] RULES.md D19. A
/// transaction a statement of which could not be undone cannot commit what
/// is left of it. It is rolled back (SQLCODE -913). Its table's rows
/// damaged, in a database kept nowhere, cannot be repaired (SQLCODE -914),
/// as no log holds them, but the table can be dropped.
#[test]
fn rows_left_undone_doom_the_transaction_and_the_table() {
    let failing = Arc::new(AtomicBool::new(false));
    let db = Database::new();
    db.register_engine(Box::new(Flaky { failing: Arc::clone(&failing) })).unwrap();
    db.place_table("X.U", "flaky").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE U (K INTEGER NOT NULL UNIQUE) CREATE TABLE V (K INTEGER)").unwrap();
    let s = db.session("X");
    s.run("INSERT INTO U VALUES (1)").unwrap();
    s.run("INSERT INTO V VALUES (1)").unwrap();
    failing.store(true, Ordering::SeqCst);
    assert_eq!(exec(&s, "INSERT INTO U VALUES (1)"), Err(Code::Damaged));
    failing.store(false, Ordering::SeqCst);
    assert_eq!(s.commit().err().map(|e| e.code), Some(Code::CommitFailed), "rolled back");
    assert_eq!(rows(&db.session("X"), "SELECT K FROM V"), Ok(vec![]), "nothing of it committed");
    let refused = db.repair_table("X.U").unwrap_err();
    assert_eq!(refused.code, Code::Damaged);
    assert!(refused.msg.contains("drop the table"), "{refused}");
    assert_eq!(db.damaged_tables().unwrap(), [table_u()]);
    db.session("X").run("DROP TABLE U CASCADE").unwrap();
    db.session("X").commit().unwrap();
    assert_eq!(db.damaged_tables().unwrap(), Vec::<QualifiedName>::new());
}

/// Verifies: [X3.135-1986 §7.3 GR3b i]; [DESIGN] RULES.md D19. Index
/// entries a failed statement left behind damage the table's indexes
/// alone; `repair_table` builds them again from its rows, after which the
/// table takes statements again and its index finds its rows, and only
/// them. An index built again is made with the options CREATE INDEX gave
/// it (RULES.md D41).
#[test]
fn index_entries_left_undone_are_repaired_at_once() {
    let failing = Arc::new(AtomicBool::new(false));
    let made = Arc::new(Mutex::new(Vec::new()));
    let db = Database::new();
    let method = FlakyIndexes { inner: BTreeMethod::in_memory(), failing: Arc::clone(&failing), made: Arc::clone(&made) };
    db.register_index_method(Box::new(method)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE U (K INTEGER NOT NULL UNIQUE, V INTEGER)").unwrap();
    let s = db.session("X");
    exec(&s, "CREATE INDEX U_V ON U (V) USING FLAKY WITH (FLAKY.FILL = 70)").unwrap();
    assert_eq!(made.lock().unwrap().drain(..).collect::<Vec<_>>(), ["FLAKY.FILL=70"]);
    s.run("INSERT INTO U VALUES (1, 10)").unwrap();
    s.commit().unwrap();
    failing.store(true, Ordering::SeqCst);
    assert_eq!(exec(&s, "INSERT INTO U VALUES (1, 20)"), Err(Code::Damaged), "its entry in U_V left");
    failing.store(false, Ordering::SeqCst);
    s.rollback().unwrap();
    assert_eq!(rows(&s, "SELECT K FROM U"), Err(Code::Damaged));
    assert_eq!(db.index_entries("U_V").unwrap(), 2, "the one left behind");
    db.repair_table("X.U").unwrap();
    assert_eq!(made.lock().unwrap().drain(..).collect::<Vec<_>>(), ["FLAKY.FILL=70"], "built again of its options");
    assert_eq!(db.damaged_tables().unwrap(), Vec::<QualifiedName>::new());
    assert_eq!(db.index_entries("U_V").unwrap(), 1);
    assert_eq!(rows(&s, "SELECT K FROM U WHERE V = 10"), Ok(vec!["1".into()]));
    s.run("INSERT INTO U VALUES (2, 20)").unwrap();
    s.commit().unwrap();
    db.repair_table("X.U").unwrap();
}

/// Verifies: [DESIGN] RULES.md D19, D25. A damaged table stops checkpoints,
/// and a clean close, so the database's last checkpoint and its log still
/// hold what the table should be; opened again, it is recovered from them,
/// the table repaired.
#[test]
fn damaged_rows_are_repaired_by_opening_again() {
    let scratch = Scratch::new("damage-reopened");
    let dir = scratch.path("db");
    let failing = Arc::new(AtomicBool::new(false));
    let open = || {
        let db = Database::new();
        db.register_engine(Box::new(Flaky { failing: Arc::clone(&failing) })).unwrap();
        let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        (db, opened)
    };
    let (db, _) = open();
    db.place_table("X.U", "flaky").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE U (K INTEGER NOT NULL UNIQUE)").unwrap();
    let s = db.session("X");
    s.run("INSERT INTO U VALUES (1)").unwrap();
    s.commit().unwrap();
    failing.store(true, Ordering::SeqCst);
    s.run("INSERT INTO U VALUES (2)").unwrap();
    assert_eq!(exec(&s, "ROLLBACK"), Err(Code::Damaged), "its insert left");
    failing.store(false, Ordering::SeqCst);
    assert!(db.repair_table("X.U").unwrap_err().msg.contains("open the database again"));
    assert_eq!(db.checkpoint().err().map(|e| e.code), Some(Code::Damaged));
    assert_eq!(db.close().err().map(|e| e.code), Some(Code::Damaged));
    drop((s, db));
    let (db, opened) = open();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(db.damaged_tables().unwrap(), Vec::<QualifiedName>::new());
    assert_eq!(rows(&db.session("X"), "SELECT K FROM U"), Ok(vec!["1".into()]));
    db.checkpoint().unwrap();
}

/// Verifies: [DESIGN] RULES.md D55, D19. A job of background work that
/// fails, a checkpoint refused while a table is damaged, keeps its error,
/// tells it as an event, and INFORMATION_SCHEMA.JOBS shows it to the
/// database's owner; the program running it is given it.
#[test]
fn a_failed_job_is_kept_told_and_shown() {
    let scratch = Scratch::new("damage-job");
    let failing = Arc::new(AtomicBool::new(false));
    let db = Database::new();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    db.register_engine(Box::new(Flaky { failing: Arc::clone(&failing) })).unwrap();
    db.open_files(&after_crash(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(1, 0))).unwrap();
    db.place_table("X.U", "flaky").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE U (K INTEGER NOT NULL UNIQUE) CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("X");
    failing.store(true, Ordering::SeqCst);
    s.run("INSERT INTO U VALUES (2)").unwrap();
    assert_eq!(exec(&s, "ROLLBACK"), Err(Code::Damaged), "U damaged");
    failing.store(false, Ordering::SeqCst);
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    kept.taken();
    assert_eq!(db.run_due().err().map(|e| e.code), Some(Code::Damaged), "the checkpoint due refused");
    let job = db.jobs().into_iter().find(|t| t.label == "turborel-checkpoint").unwrap();
    assert_eq!(job.last_error.map(|e| e.code), Some(Code::Damaged));
    assert!(kept.taken().iter().any(|(_, e)| e.contains("Thread") && e.contains("Failed")), "told");
    let shown = "SELECT LAST_ERROR FROM INFORMATION_SCHEMA.JOBS WHERE LABEL = 'turborel-checkpoint'";
    let error = rows(&db.session("OWNER"), shown).unwrap();
    assert!(error[0].contains("damaged"), "{error:?}");
}
