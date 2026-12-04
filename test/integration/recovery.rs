//! Recovery on start (RULES.md D25). A database rebuilt
//! from its log after a crash holds exactly what was committed, with its
//! definitions, indexes and constraints; engines that keep their own data
//! have uncommitted changes undone; and recovery refuses what it cannot do.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use turborel::catalog::TableDesc;
use turborel::db::{Database, OpenOptions, Opened, Standby};
use turborel::disk::block::{BlockFile, BlockOptions};
use turborel::error::{Code, Result};
use turborel::log::{FileLogOptions, Log, MemoryLog};
use turborel::storage::{Row, RowId, Rows, StorageEngine, TableStorage};
use turborel::txn::{Persistence, TxCapabilities, TxId};

use turborel::value::{Decimal, Value};

use crate::common::{Counted, MemoryTable, Scratch, after_crash, rows, sorted};
use crate::database::{files_at, read_file, write_file};
use crate::logs::{self, BuiltIn};

/// Verifies: [X3.135-1986 §4.16, §8.2 GR3, §8.9]; [DESIGN] RULES.md D25
/// (recovery). After a crash, a database rebuilt from its file log holds the
/// committed transactions' rows and only those, not a rolled-back one's,
/// not a failed statement's, not those of a transaction still open at the
/// crash; its `<schema>`, index and UNIQUE constraint are back, the index
/// rebuilt from the rows; new transactions take ids past the log's; and
/// recovering again, from the log grown since, gives the same rows and the
/// new ones.
#[test]
fn a_crashed_database_recovers_what_was_committed() {
    let scratch = Scratch::new("recovery-crash");
    logs::a_crashed_database_recovers_what_was_committed(&BuiltIn(FileLogOptions::default()), &scratch.path("log"));
}

/// Verifies: [DESIGN] RULES.md D25 (recovery). Tables are recovered into the
/// engines they were placed in, which must be registered before recovery
/// (SQLCODE -910 otherwise).
#[test]
fn tables_return_to_their_engines() {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let db = Database::new();
    db.register_engine(Box::new(Shared::new(Persistence::Logged))).unwrap();
    db.place_table("A.T", "shared").unwrap();
    db.set_log(Arc::clone(&log)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let missing = Database::new();
    assert_eq!(missing.recover(Arc::clone(&log)).err().map(|e| e.code), Some(Code::Api), "engine \"shared\" not registered");
    let back = Database::new();
    let engine = Shared::new(Persistence::Logged);
    let tables = Arc::clone(&engine.tables);
    back.register_engine(Box::new(engine)).unwrap();
    back.recover(log).unwrap();
    assert!(tables.lock().unwrap().contains_key("T"), "A.T was created in engine \"shared\"");
}

/// An engine whose tables outlive a database. Every database it is
/// registered with shares them, as a file-backed engine's would be, found
/// again by name after a crash.
struct Shared {
    persistence: Persistence,
    tables: Arc<Mutex<HashMap<String, Arc<MemoryTable>>>>,
}

impl Shared {
    fn new(persistence: Persistence) -> Shared {
        Shared { persistence, tables: Arc::default() }
    }
}

struct SharedTable {
    rows: Arc<MemoryTable>,
    persistence: Persistence,
}

impl StorageEngine for Shared {
    fn name(&self) -> &'static str {
        "shared"
    }
    fn create_table(&self, desc: &TableDesc) -> Result<Box<dyn TableStorage>> {
        let rows = Arc::clone(self.tables.lock().unwrap().entry(desc.name.ident.clone()).or_default());
        Ok(Box::new(SharedTable { rows, persistence: self.persistence }))
    }
}

impl TableStorage for SharedTable {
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
    fn scan(self: Arc<Self>, _: TxId, _: &[usize]) -> Rows {
        self.rows.live_rows()
    }
    fn row_count(&self) -> usize {
        self.rows.row_count()
    }
    fn capabilities(&self) -> TxCapabilities {
        TxCapabilities { persistence: self.persistence, ..TxCapabilities::default() }
    }
}

/// Verifies: [DESIGN] RULES.md D25 (recovery). A `Forced` engine keeps its
/// own data, and the changes of a transaction open at the crash, which it
/// holds, are undone from their before-images, a row it inserted removed,
/// a row it updated put back; the changes that stand are redone into it,
/// as one of a commit in doubt was never told it, which changes nothing
/// of a row it holds already.
#[test]
fn a_forced_engine_has_uncommitted_changes_undone() {
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let engine = Shared::new(Persistence::Forced);
    let tables = Arc::clone(&engine.tables);
    let db = Database::new();
    db.register_engine(Box::new(engine)).unwrap();
    db.use_engine("shared").unwrap();
    // A memory log is not durable, which `Strict` refuses for a `Forced`
    // engine's writes.
    db.set_transaction_policy(turborel::txn::Policy::Permissive).unwrap();
    db.set_log(Arc::clone(&log)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, V CHAR(4))").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1, 'kept')").unwrap();
    s.commit().unwrap();
    s.run("INSERT INTO T VALUES (2, 'open')").unwrap();
    s.run("UPDATE T SET V = 'open' WHERE K = 1").unwrap();
    // At the crash, the engine's tables hold the open transaction's changes.
    let back = Database::new();
    back.register_engine(Box::new(Shared { persistence: Persistence::Forced, tables })).unwrap();
    let report = back.recover(log).unwrap();
    assert_eq!((report.redone, report.undone), (1, 2));
    assert_eq!(sorted(&back.session("A"), "SELECT K, V FROM T"), ["1,kept"]);
}

/// Verifies: [DESIGN] RULES.md D57. What a table keeps outside its
/// database's directory and log is by default as its persistence says. A
/// database a group keeps, promoted, makes a logged or scratch table of an
/// engine, and refuses a forced or external one (SQLCODE -900, SQLSTATE
/// TBR02), which no state transfer carries. A database that holds an
/// external table is not promoted.
#[test]
fn a_replicated_database_makes_tables_its_log_and_files_carry() {
    use Persistence::{External, Forced, Logged, None as Unkept};
    for (persistence, kept) in [(Logged, false), (Forced, true), (External, true), (Unkept, false)] {
        let db = Database::new();
        db.register_engine(Box::new(Shared::new(persistence))).unwrap();
        db.set_transaction_policy(turborel::txn::Policy::Permissive).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
        db.place_table("A.T", "shared").unwrap();
        db.promote(Arc::new(MemoryLog::new())).unwrap();
        let made = db.session("A").run("CREATE TABLE T (K INTEGER)");
        let refused = made.err().map(|e| (e.code, e.sqlstate().as_str().to_owned()));
        assert_eq!(refused, kept.then(|| (Code::Unsupported, "TBR02".to_owned())), "{persistence:?}");
    }
    let holding = Database::new();
    holding.register_engine(Box::new(Shared::new(External))).unwrap();
    holding.set_transaction_policy(turborel::txn::Policy::Permissive).unwrap();
    holding.place_table("A.T", "shared").unwrap();
    holding.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let refused = holding.promote(Arc::new(MemoryLog::new())).unwrap_err();
    assert_eq!((refused.code, refused.sqlstate().as_str()), (Code::Unsupported, "TBR02"), "{refused}");
}

/// Verifies: [DESIGN] RULES.md D25 (recovery). A database that already holds
/// a schema is refused (SQLCODE -910), as is a log holding a malformed
/// record (SQLCODE -916).
#[test]
fn recovery_refuses_what_it_cannot_do() {
    let db = crate::common::setup();
    assert_eq!(db.recover(Arc::new(MemoryLog::new())).err().map(|e| e.code), Some(Code::Api));
    let log = MemoryLog::new();
    log.append(b"not a record").unwrap();
    assert_eq!(Database::new().recover(Arc::new(log)).err().map(|e| e.code), Some(Code::Corrupt));
}

/// Verifies: [X3.135-1986 §4.16]; [DESIGN] RULES.md D25, D38. The row
/// changes recovery reads past MEMORY.WORK_BYTES are written to spill areas and
/// read back to undo, redo and mend the indexes. Committed changes stand,
/// the open transaction's are undone, newest first, and the index holds
/// one entry a row,
/// under its key now.
#[test]
fn recovery_reads_its_changes_a_segment_at_a_time() {
    let scratch = Scratch::new("recovery-spilled");
    let dir = scratch.path("db");
    let open = |counted: &Counted| {
        let db = Database::new();
        db.set_spill(Box::new(counted.clone())).unwrap();
        let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
        (db, opened)
    };
    let (crashed, _) = open(&Counted::default());
    crashed.set_setting("MEMORY.WORK_BYTES", &Value::Exact(Decimal::new(64 << 10, 0))).unwrap();
    crashed.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHARACTER(40))").unwrap();
    crashed.create_index("T_V", "S.T", &["V"], "btree").unwrap();
    crashed.checkpoint().unwrap();
    let (s, open_tx) = (crashed.session("S"), crashed.session("S"));
    for from in (0..3000).step_by(500) {
        let values: Vec<String> = (from..from + 500).map(|k| format!("({k}, 'v{k}')")).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    s.run("UPDATE T SET V = 'u' WHERE K < 1500").unwrap();
    s.commit().unwrap();
    // Still open at the crash, its session kept, as the files are reopened.
    // Each of its rows changed twice, undone newest first.
    open_tx.run("UPDATE T SET V = 'open' WHERE K >= 1500").unwrap();
    open_tx.run("UPDATE T SET V = 'again' WHERE K >= 1500").unwrap();
    // Its changes in the pages the checkpoint holds, for recovery to undo.
    crashed.checkpoint().unwrap();
    drop((s, crashed));
    let counted = Counted::default();
    let (db, opened) = open(&counted);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert!(counted.taken() > 0, "its changes spilled");
    let s = db.session("S");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T WHERE V = 'u'"), Ok(vec!["1500".into()]));
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T WHERE V = 'open' OR V = 'again'"), Ok(vec!["0".into()]));
    assert_eq!(rows(&s, "SELECT K FROM T WHERE V = 'v2999'"), Ok(vec!["2999".into()]));
    assert_eq!(db.index_entries("T_V").unwrap(), 3000, "one a row");
    drop(open_tx);
}

/// Verifies: [DESIGN] RULES.md D25, D40, recovery from a damaged or torn
/// log. A database whose log is damaged in its middle, a record failing its
/// checksum before valid ones, is refused as it opens (SQLCODE -916), its
/// log unchanged; one whose last record a crash tore is recovered, the
/// torn record cut, and the bytes cut are reported (`RecoveryReport::cut`)
/// and told in the `opened` event.
///
/// Regression test (R-TEST-7). The damaged log was cut at the damage,
/// committed records after it lost, and no report or event said so.
#[test]
fn a_damaged_log_is_refused_and_a_torn_one_reported() {
    let scratch = Scratch::new("recovery-torn-log");
    let dir = scratch.path("db");
    let crashed = Database::new();
    crashed.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    crashed.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = crashed.session("A");
    for k in 0..5_i32 {
        s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
        s.commit().unwrap();
    }
    let segment = dir.join("log").join("segment-0000000000.log");
    // Read and damaged as a process after a crash reaches them, in the
    // tests' store when there is one (RULES.md D1544).
    let bytes = read_file(&dir, &segment);
    let mut damaged = bytes.clone();
    damaged[usize::try_from(turborel::disk::block::HEADER_LEN).unwrap() + 9] ^= 0x55;
    write_file(&dir, &segment, &damaged);
    let refused = Database::new().open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap_err();
    assert_eq!(refused.code, Code::Corrupt);
    assert!(refused.msg.contains("is damaged at offset"), "{refused}");
    assert_eq!(read_file(&dir, &segment), damaged, "unchanged");
    // A record's first 10 bytes written over the zeros filled ahead of the
    // records, the crash before the rest.
    write_file(&dir, &segment, &bytes);
    let filled = BlockOptions { ahead: 1, ..BlockOptions::default() };
    let (fs, held) = files_at(&dir);
    let (blocks, _) = BlockFile::open(&*fs, &segment, &turborel::hash::builtin(), &[], filled).unwrap();
    let records_end = usize::try_from(blocks.end().0).unwrap();
    drop((blocks, held));
    let mut torn = bytes.clone();
    torn[records_end..records_end + 4].copy_from_slice(&200_u32.to_le_bytes());
    torn[records_end + 4..records_end + 10].copy_from_slice(&[0xAB; 6]);
    write_file(&dir, &segment, &torn);
    let kept = crate::common::Kept::default();
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    let Opened::Recovered(report) = opened else { panic!("{opened:?}") };
    assert_eq!(report.cut, 10);
    assert!(kept.taken().iter().any(|(_, e)| e.contains("Opened(Recovered") && e.contains("cut: 10")), "told");
    assert_eq!(rows(&db.session("A"), "SELECT COUNT(*) FROM T"), Ok(vec!["5".into()]));
    drop((s, crashed));
}

/// Verifies: [DESIGN] RULES.md D814, D25. A table whose leaves were merged
/// recovers what was committed. Four rows in five deleted leave every
/// leaf sparse, so their garbage collected merges them, some before the
/// last checkpoint and some after it, redone from the log; rows inserted
/// after are kept. After the crash, the table and its index hold exactly
/// the rows left, found by key and scanned.
#[test]
fn a_table_whose_leaves_merged_recovers_what_was_committed() {
    let scratch = Scratch::new("recovery-merged");
    let dir = scratch.path("db");
    let crashed = Database::new();
    crashed.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    crashed.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHARACTER(200))").unwrap();
    crashed.create_index("T_V", "S.T", &["V"], "btree").unwrap();
    let s = crashed.session("S");
    for from in (0..3000).step_by(500) {
        let values: Vec<String> = (from..from + 500).map(|k| format!("({k}, 'v{k}')")).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
    s.run("DELETE FROM T WHERE MOD(K, 5) <> 0 AND K < 1500").unwrap();
    s.commit().unwrap();
    s.collect();
    crashed.checkpoint().unwrap();
    s.run("DELETE FROM T WHERE MOD(K, 5) <> 0 AND K >= 1500").unwrap();
    s.commit().unwrap();
    s.collect();
    s.run("INSERT INTO T VALUES (3000, 'v3000'), (3001, 'v3001')").unwrap();
    s.commit().unwrap();
    drop((s, crashed));
    let db = Database::new();
    let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    let s = db.session("S");
    assert_eq!(rows(&s, "SELECT COUNT(*), SUM(K) FROM T"), Ok(vec!["602,904501".into()]));
    assert_eq!(rows(&s, "SELECT TRIM(V) FROM T WHERE K = 2995"), Ok(vec!["v2995".into()]));
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T WHERE K = 2996"), Ok(vec!["0".into()]));
    assert_eq!(rows(&s, "SELECT K FROM T WHERE V = 'v1500'"), Ok(vec!["1500".into()]));
    assert_eq!(db.index_entries("T_V").unwrap(), 602, "one a row");
}

/// Verifies: [DESIGN] RULES.md D1607. A database recovered after a crash,
/// with commits past its image, holds as stamped the highest commit
/// timestamp the log names past the image, as its replay read it, so its
/// undo store's life begins past it. Its next commit is stamped above it.
#[test]
fn recovery_holds_stamped_the_commits_past_its_image() {
    let scratch = Scratch::new("recovery-stamped");
    let dir = scratch.path("db");
    let crashed = Database::new();
    crashed.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    crashed.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER PRIMARY KEY, V INTEGER)").unwrap();
    let s = crashed.session("S");
    s.run("INSERT INTO T VALUES (1, 0)").unwrap();
    s.commit().unwrap();
    crashed.checkpoint().unwrap();
    let imaged = crashed.latest_commit_timestamp().unwrap();
    for v in 1..=5 {
        s.run(&format!("UPDATE T SET V = {v}")).unwrap();
        s.commit().unwrap();
    }
    let latest = crashed.latest_commit_timestamp().unwrap();
    assert!(latest > imaged, "commits past the image");
    drop((s, crashed));
    let _ = turborel::db::opened_stamped();
    let db = Database::new();
    let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(turborel::db::opened_stamped(), Some(latest), "the highest commit past the image");
    let s = db.session("S");
    s.run("UPDATE T SET V = 6").unwrap();
    s.commit().unwrap();
    assert!(db.latest_commit_timestamp().unwrap() > latest, "the next commit is stamped above it");
    assert_eq!(rows(&s, "SELECT V FROM T"), Ok(vec!["6".into()]));
}
