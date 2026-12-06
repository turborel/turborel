//! A database's files kept in a store (RULES.md D1530 to D1545). The store
//! is a backup target, here a directory target or one that fails as a test
//! says (`faults.rs`). The tests run a database with its files there and
//! only its cache local, check the file system's contract and the store's
//! fencing, and make, open and drop copies of a database as of a point,
//! and acknowledge commits through a local journal (`journals.rs`).
//! They crash each step and race the sweep of versions against copies,
//! and fence an opener another claimed the store from (`claims.rs`).

use std::path::Path;
use std::sync::Arc;

use turborel::backup::{BackupTarget, DirectoryTarget};
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::disk::store::{StoreFileSystem, StoreOptions};

use crate::common::Scratch;
use crate::database::{LockingEngine, small_pool};

mod backend;
mod claims;
mod copies;
mod crashes;
mod faults;
mod history;
mod journals;
mod races;
mod restores;
mod sweeps;

/// The cache of a file system the tests make, the default of
/// STORAGE.CACHE_BYTES.
pub const CACHE: usize = 128 << 20;

/// A directory target at `name` in `scratch`.
pub fn store_at(scratch: &Scratch, name: &str) -> Arc<dyn BackupTarget> {
    std::fs::create_dir_all(scratch.path(name)).unwrap();
    Arc::new(DirectoryTarget::new(&format!("dir:{name}"), &scratch.path(name)).unwrap())
}

/// A file system over `store`, a process of its own, its cache of `cache`
/// bytes and its unsynced files on the operating system's.
pub fn on_store(store: &Arc<dyn BackupTarget>, cache: usize) -> StoreFileSystem {
    let options = StoreOptions { cache_bytes: cache, local: Arc::new(OsFileSystem), budget: None };
    StoreFileSystem::new(Arc::clone(store), options).unwrap()
}

/// `on_store`, as a database opens it.
pub fn fs_of(store: &Arc<dyn BackupTarget>) -> Arc<dyn FileSystem> {
    Arc::new(on_store(store, CACHE))
}

/// The database in `dir` of `fs`, opened with a small buffer pool and
/// `LockingEngine` registered, as `logs::open_kept` opens one.
pub fn opened(fs: &Arc<dyn FileSystem>, dir: &Path) -> Database {
    let db = Database::new();
    db.register_engine(Box::new(LockingEngine)).unwrap();
    small_pool(&db, 32);
    db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db
}

/// `db`, owned by OWNER, as the statements of copies ask.
pub fn owned(db: &Database) {
    if db.owner().unwrap().is_none() {
        db.create_user("OWNER", b"x").unwrap();
        db.set_owner("OWNER").unwrap();
    }
}

/// The objects of the space of directory `dir` in `store`, with their bytes.
pub fn objects_of(store: &dyn BackupTarget, dir: &Path) -> Vec<(String, Vec<u8>)> {
    let prefix = format!("{}/", turborel::disk::store::space_name(dir));
    store
        .list(&prefix)
        .unwrap()
        .into_iter()
        .filter(|n| n.strip_prefix(&prefix).is_some_and(|rest| rest.starts_with('-')))
        .map(|n| {
            let bytes = store.read(&n, 0, u32::MAX).unwrap();
            (n, bytes)
        })
        .collect()
}

/// Schema APP with table T of `n` rows, K from 0 and V as K, committed.
pub fn base(db: &Database, n: i64) {
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL, V INTEGER, FILLER CHAR(100))").unwrap();
    let s = db.session("APP");
    for first in (0..n).step_by(500) {
        let values: Vec<String> = (first..n.min(first + 500)).map(|k| format!("({k}, {k}, 'p')")).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
}

/// What a test compares of T: its rows, the sum of V and the highest K.
pub fn state(db: &Database) -> Vec<String> {
    crate::database::rows(&db.session("APP"), "SELECT COUNT(*), SUM(V), MAX(K) FROM T").unwrap()
}

/// Runs `sql` in `db` as its owner, committed after.
pub fn as_owner(db: &Database, sql: &str) -> turborel::error::Result<()> {
    let s = db.session("OWNER");
    s.run(sql)?;
    Ok(())
}

/// Verifies: [DESIGN] RULES.md D2521. A store's cache takes
/// STORAGE.CACHE_BYTES while the database runs, lowered and raised, and
/// the database reads and writes on through it whole, kept as it opens
/// again.
#[test]
fn a_stores_cache_moves_with_its_setting() {
    let scratch = Scratch::new("store-cache-live");
    let store = store_at(&scratch, "store");
    let kept = Arc::new(on_store(&store, CACHE));
    let fs: Arc<dyn FileSystem> = Arc::clone(&kept) as Arc<dyn FileSystem>;
    let db = opened(&fs, &scratch.path("db"));
    base(&db, 2_000);
    let whole = state(&db);
    let bytes = |n: i128| turborel::value::Value::Exact(turborel::value::Decimal::new(n, 0));
    db.set_setting("STORAGE.CACHE_BYTES", &bytes(1 << 16)).unwrap();
    assert_eq!(kept.cache_limit(), 1 << 16, "lowered at once");
    assert_eq!(state(&db), whole, "read through the smaller cache");
    db.set_setting("STORAGE.CACHE_BYTES", &bytes(64 << 20)).unwrap();
    assert_eq!(kept.cache_limit(), 64 << 20, "raised at once");
    base_more(&db);
    let more = state(&db);
    assert_ne!(more, whole);
    db.close().unwrap();
    drop(db);
    assert_eq!(state(&opened(&fs_of(&store), &scratch.path("db"))), more, "what it wrote kept");
}

/// One more row of T, committed.
fn base_more(db: &Database) {
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (2000, 1, 'p')").unwrap();
    s.commit().unwrap();
}
