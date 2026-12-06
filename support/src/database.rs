//! Fixtures over a database, through Turborel's public API alone (RULES.md
//! R-TEST-10). They are a schema with rows, a query's rows as strings, an
//! engine whose tables keep nothing on disk, a sparse vector's SQL, and the file systems and
//! checksum of files made by tests. The log suites use them (`logs.rs`), and so do the core's
//! integration tests, which include this file (`#[path]`) as they include
//! `types.rs`, so it is written once.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn,
    clippy::missing_panics_doc,
    clippy::missing_errors_doc,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    clippy::default_numeric_fallback,
    clippy::wildcard_enum_match_arm,
    clippy::cognitive_complexity,
    clippy::shadow_unrelated,
    reason = "test code: a panic is a test failure, its fixtures literal, a database rebound once dropped (RULES.md R-TEST-4)"
)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use turborel::backup::{BackupTarget, DirectoryTarget, MemoryTarget};
use turborel::catalog::TableDesc;
use turborel::db::{Database, Session};
use turborel::disk::io::{DiskFile, FileLock, FileSystem, OpenMode, OsFileSystem};
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::error::{Code, Result, SqlError};
use turborel::hash::HashFunction;
use turborel::hash::crc::{CRC32_ISCSI, Crc};
use turborel::storage::{Row, RowId, Rows, StorageEngine, TableStorage};
use turborel::txn::TxId;
use turborel::value::{Decimal, Value};

/// Schema `APP` with tables `T` (hash index on NAME, btree on AMT) and `U`.
/// `T` holds rows 1-3 and `U` two rows.
pub fn setup() -> Database {
    fill(Database::new())
}

/// `db` given schema `APP` and the rows of `setup`.
pub fn fill(db: Database) -> Database {
    db.schema(
        "CREATE SCHEMA AUTHORIZATION APP
           CREATE TABLE T (ID INTEGER NOT NULL UNIQUE, NAME CHAR(6), AMT DECIMAL(6,2), F REAL)
           CREATE TABLE U (ID INTEGER NOT NULL, CODE CHAR(3) NOT NULL, UNIQUE (ID, CODE))",
    )
    .unwrap();
    db.create_index("T_NAME", "APP.T", &["NAME"], "hash").unwrap();
    db.create_index("T_AMT", "APP.T", &["AMT"], "btree").unwrap();
    {
        let s = db.session("APP");
        s.run("INSERT INTO T VALUES (1, 'ANN', 10.50, 1.5E0)").unwrap();
        s.run("INSERT INTO T VALUES (2, 'BOB', -3, 2)").unwrap();
        s.run("INSERT INTO T (ID) VALUES (3)").unwrap();
        s.run("INSERT INTO U VALUES (1, 'A')").unwrap();
        s.run("INSERT INTO U VALUES (1, 'B')").unwrap();
    }
    db
}

/// All result rows as strings, or the error code.
pub fn rows(s: &Session, sql: &str) -> std::result::Result<Vec<String>, Code> {
    let mut c = s.open_cursor(sql).map_err(|e| e.code)?;
    let mut out = Vec::new();
    while let Some(r) = c.fetch().map_err(|e| e.code)? {
        out.push(r.iter().map(ToString::to_string).collect::<Vec<_>>().join(","));
    }
    Ok(out)
}

/// `rows` of `sql`, which must succeed, sorted.
pub fn sorted(s: &Session, sql: &str) -> Vec<String> {
    let mut found = rows(s, sql).unwrap();
    found.sort();
    found
}

/// Number of rows `sql` returns, or `usize::MAX` if it fails.
pub fn count(s: &Session, sql: &str) -> usize {
    rows(s, sql).map_or(usize::MAX, |r| r.len())
}

/// The Information Schema's tables that show what a database is doing
/// now, not what it holds, so differ between two runs of it, or two
/// replicas of it.
pub const RUNNING: [&str; 11] = [
    "COLUMN_STATISTICS",
    "FILES",
    "INDEX_STATISTICS",
    "JOBS",
    "MEMORY_RESERVATIONS",
    "RETAINED_HISTORY",
    "STATEMENT_LATENCY",
    "STATEMENT_PLANS",
    "STATEMENT_STATISTICS",
    "TABLE_ACTIVITY",
    "TABLE_STATISTICS",
];

/// What `db` holds, as its users see it. These are each Information Schema
/// table's rows but those of `RUNNING`, each base table's rows, and each
/// index's entries, through a session of each of `readers`, sorted. Two databases
/// that hold the same rows and the same catalog give the same. The
/// maintenance pass runs first, so the versions a commit leaves for a later
/// batch (RULES.md D920) are collected and each index counts only the
/// entries of rows its table holds.
pub fn contents(db: &Database, readers: &[&str]) -> Vec<String> {
    db.maintain().unwrap();
    let mut found = Vec::new();
    for &user in readers {
        let s = db.session(user);
        let tables = rows(&s, "SELECT TABLE_SCHEMA, TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_TYPE <> 'VIEW'").unwrap();
        for table in tables {
            let (schema, name) = table.split_once(',').unwrap();
            if schema == "INFORMATION_SCHEMA" && RUNNING.contains(&name) {
                continue;
            }
            let mut read = rows(&s, &format!("SELECT * FROM {schema}.{name}")).unwrap();
            read.sort();
            found.extend(read.into_iter().map(|row| format!("{user} {schema}.{name}: {row}")));
        }
        let indexes = rows(&s, "SELECT INDEX_NAME FROM INFORMATION_SCHEMA.INDEXES").unwrap();
        found.extend(indexes.iter().map(|ix| format!("{user} {ix}: {} entries", db.index_entries(ix.trim()).unwrap())));
        s.commit().unwrap();
    }
    found
}

/// The SQL of `entries`, (dimension, weight) pairs, as a sparse vector of 100
/// dimensions of FLOAT32 weights.
pub fn sparse_vector(entries: &[(u32, f64)]) -> String {
    let dims: Vec<String> = entries.iter().map(|(d, _)| d.to_string()).collect();
    let weights: Vec<String> = entries.iter().map(|(_, w)| format!("{w}")).collect();
    format!("TO_VECTOR('[100,[{}],[{}]]', 100, 'FLOAT32', 'SPARSE')", dims.join(","), weights.join(","))
}

/// An exact number of scale 0.
pub fn number(n: impl Into<i128>) -> Value {
    Value::Exact(Decimal::new(n.into(), 0))
}

/// `db` given a buffer pool of `pages` pages of 8 KiB, before it is
/// opened from its files, so pages are written back as it runs.
pub fn small_pool(db: &Database, pages: i128) {
    db.set_setting("STORAGE.POOL_BYTES", &number(pages * 8192)).unwrap();
}

/// CRC-32C, the checksum of the files the tests make.
pub fn crc32c() -> Arc<dyn HashFunction> {
    Arc::new(Crc::new(CRC32_ISCSI).unwrap())
}

/// The operating system's file system.
pub fn os() -> Arc<dyn FileSystem> {
    Arc::new(OsFileSystem)
}

/// The operating system's file system as a process sees it whose earlier
/// openers of a database have all crashed. Tests crash a database by
/// leaving it and then open it again. The system gives a crashed process's
/// locks up (`FileSystem::lock`), so here no lock stands against another.
///
/// A lock taken is taken from its holder, which may still run in the test.
/// A file beside the database's directory keeps the number of its takings,
/// and each taker holds the lock while its own number stands there
/// (`FileLock::taken_over`). The count is not kept in the lock file itself.
/// An earlier opener may still hold that file, and a system that locks a
/// file's bytes then refuses to let another handle read it.
pub struct AfterCrash;

/// The number of takings lock file `file` keeps, 0 if none.
fn takings(file: &dyn DiskFile) -> Result<u64> {
    let mut bytes = [0_u8; 8];
    let read = file.read_at(&mut bytes, 0)?;
    Ok(if read == bytes.len() { u64::from_le_bytes(bytes) } else { 0 })
}

impl FileSystem for AfterCrash {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        OsFileSystem.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        OsFileSystem.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        OsFileSystem.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        OsFileSystem.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        OsFileSystem.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        OsFileSystem.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        OsFileSystem.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        OsFileSystem.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        let path = &takings_beside(path);
        let mode = if OsFileSystem.exists(path)? { OpenMode::ReadWrite } else { OpenMode::CreateNew };
        let file: Arc<dyn DiskFile> = Arc::from(OsFileSystem.open(path, mode)?);
        let taking = takings(&*file)?.wrapping_add(1);
        file.write_all_at(&taking.to_le_bytes(), 0)?;
        Ok(FileLock::taken_over((), Arc::new(move || takings(&*file).is_ok_and(|now| now == taking))))
    }
}

/// The file of lock file `lock`'s takings. It lies beside its database's
/// directory and is named after it, so it is no file of the database.
fn takings_beside(lock: &Path) -> PathBuf {
    let dir = lock.parent().unwrap_or(lock);
    let name = dir.file_name().map_or_else(|| "database".into(), |n| n.to_string_lossy().into_owned());
    dir.with_file_name(format!("{name}.takings"))
}

/// `AfterCrash`, for a test that crashes a database and opens it again.
///
/// With `TURBOREL_TEST_STORE` set, its files are kept in a store instead
/// (RULES.md D1544), its unsynced files in `AfterCrash`. The store is a
/// directory target at the path the variable names, or one in memory if it
/// names `memory`, shared by every test of the process. Each call is a
/// process of its own, with a cache of its own, so a database opened again
/// through a new one reads what the store holds alone. A lock is taken over
/// from an earlier opener, which is then fenced (RULES.md D1534).
pub fn after_crash() -> Arc<dyn FileSystem> {
    match test_store() {
        Some(store) => {
            let options = StoreOptions { cache_bytes: STORE_CACHE, local: Arc::new(AfterCrash), budget: None };
            Arc::new(StoreFileSystem::new(store, options).unwrap())
        }
        None => Arc::new(AfterCrash),
    }
}

/// The file system a test first opens a database through when it opens
/// the database again later through `after_crash`. With
/// `TURBOREL_TEST_STORE` set it is a process of the tests' store, so the
/// later process finds there what this one made. Else it is the operating
/// system's.
pub fn files() -> Arc<dyn FileSystem> {
    match test_store() {
        Some(_) => after_crash(),
        None => os(),
    }
}

/// The variable that runs the tests' files on a store (`after_crash`).
pub const TEST_STORE: &str = "TURBOREL_TEST_STORE";

/// The cache of each file system over the tests' store, the default of
/// STORAGE.CACHE_BYTES.
const STORE_CACHE: usize = 128 << 20;

/// The store `TURBOREL_TEST_STORE` names, made once a process.
pub fn test_store() -> Option<Arc<dyn BackupTarget>> {
    static STORE: OnceLock<Option<Arc<dyn BackupTarget>>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let named = std::env::var(TEST_STORE).ok().filter(|v| !v.is_empty())?;
            let store: Arc<dyn BackupTarget> = if named == "memory" {
                Arc::new(MemoryTarget::new("memory:tests"))
            } else {
                std::fs::create_dir_all(&named).unwrap();
                Arc::new(DirectoryTarget::new(&format!("dir:{named}"), Path::new(&named)).unwrap())
            };
            Some(store)
        })
        .clone()
}

/// The bytes of file `file` of database directory `dir`, as a process
/// opening the database after a crash reads them: from the tests' store
/// when there is one, else from the disk.
pub fn read_file(dir: &Path, file: &Path) -> Vec<u8> {
    let Some(fs) = test_store().map(|_| after_crash()) else { return std::fs::read(file).unwrap() };
    let _held = fs.lock(&dir.join(LOCK_FILE)).unwrap();
    let opened = fs.open(file, OpenMode::ReadOnly).unwrap();
    let mut bytes = vec![0; usize::try_from(opened.size().unwrap()).unwrap()];
    if !bytes.is_empty() {
        opened.read_exact_at(&mut bytes, 0).unwrap();
    }
    bytes
}

/// Makes file `file` of database directory `dir` hold `bytes`, durably,
/// as damage done to it between two processes: in the tests' store when
/// there is one, else on the disk.
pub fn write_file(dir: &Path, file: &Path, bytes: &[u8]) {
    let Some(fs) = test_store().map(|_| after_crash()) else { return std::fs::write(file, bytes).unwrap() };
    let _held = fs.lock(&dir.join(LOCK_FILE)).unwrap();
    let opened = fs.open(file, OpenMode::ReadWrite).unwrap();
    opened.set_size(0).unwrap();
    opened.write_all_at(bytes, 0).unwrap();
    opened.sync(turborel::disk::io::Durability::Full).unwrap();
}

/// A file system that reaches the files of database directory `dir` as a
/// process opening the database after a crash does, with its lock of
/// `dir` held while it is kept: the tests' store's when there is one, else
/// the disk's, which needs none.
pub fn files_at(dir: &Path) -> (Arc<dyn FileSystem>, Option<FileLock>) {
    match test_store() {
        Some(_) => {
            let fs = after_crash();
            let held = fs.lock(&dir.join(LOCK_FILE)).unwrap();
            (fs, Some(held))
        }
        None => (Arc::new(OsFileSystem), None),
    }
}

/// The paths in directory `path` of database directory `dir`, sorted, as
/// a process opening the database after a crash finds them: in the tests'
/// store when there is one, else on the disk.
pub fn listed(dir: &Path, path: &Path) -> Vec<PathBuf> {
    let (fs, held) = files_at(dir);
    let found = fs.read_dir(path).unwrap();
    drop(held);
    found
}

/// The lock file of a database's directory, as the database names it.
const LOCK_FILE: &str = "lock";

/// A table in memory that leaves undo and isolation to the coordinator
/// (`TxCapabilities::default()`). It is the base of the test engines that
/// check what the coordinator does for such an engine, and of
/// `LockingEngine`. Rows are kept by id. A deleted row leaves a hole, so ids
/// are never given again.
#[derive(Default)]
pub struct MemoryTable {
    rows: Mutex<Vec<Option<Row>>>,
}

impl MemoryTable {
    /// Every live row, with its id, copied as of now. A scan of it gives
    /// these, and so does a scan of the test engines that wrap it.
    pub fn live_rows(&self) -> Rows {
        let rows: Vec<_> = self.rows.lock().unwrap().iter().enumerate().filter_map(|(i, r)| Some((i as u64, r.clone()?))).collect();
        Box::new(rows.into_iter().map(Ok))
    }

    /// An empty table.
    pub fn new() -> MemoryTable {
        MemoryTable::default()
    }
}

fn no_row<T>(id: RowId) -> Result<T> {
    Err(SqlError::new(Code::Api, format!("no row {id}")))
}

impl TableStorage for MemoryTable {
    fn insert(&self, _tx: TxId, row: Row) -> Result<RowId> {
        let mut rows = self.rows.lock().unwrap();
        rows.push(Some(row));
        Ok(rows.len() as u64 - 1)
    }
    fn update(&self, _tx: TxId, id: RowId, row: Row) -> Result<()> {
        match self.rows.lock().unwrap().get_mut(id as usize) {
            Some(Some(live)) => {
                *live = row;
                Ok(())
            }
            _ => no_row(id),
        }
    }
    fn delete(&self, _tx: TxId, id: RowId) -> Result<()> {
        match self.rows.lock().unwrap().get_mut(id as usize) {
            Some(slot @ Some(_)) => {
                *slot = None;
                Ok(())
            }
            _ => no_row(id),
        }
    }
    fn restore(&self, _tx: TxId, id: RowId, row: Row) -> Result<()> {
        let mut rows = self.rows.lock().unwrap();
        if rows.len() <= id as usize {
            rows.resize(id as usize + 1, None);
        }
        rows[id as usize] = Some(row);
        Ok(())
    }
    fn get(&self, _tx: TxId, id: RowId) -> Result<Option<Row>> {
        Ok(self.rows.lock().unwrap().get(id as usize).cloned().flatten())
    }
    fn scan(self: Arc<Self>, _: TxId, _: &[usize]) -> Rows {
        self.live_rows()
    }
    fn row_count(&self) -> usize {
        self.rows.lock().unwrap().iter().flatten().count()
    }
}

/// An engine of `MemoryTable`s, named "locking". Its tables are isolated by
/// the coordinator's table locks and undone by its undo log.
pub struct LockingEngine;

/// The name of `LockingEngine`.
pub const LOCKING: &str = "locking";

impl StorageEngine for LockingEngine {
    fn name(&self) -> &'static str {
        LOCKING
    }
    fn create_table(&self, _desc: &TableDesc) -> Result<Box<dyn TableStorage>> {
        Ok(Box::new(MemoryTable::new()))
    }
}
