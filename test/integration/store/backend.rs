//! A database whose files are kept in a store, and the store's file
//! system's contract (RULES.md D1530 to D1536).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use turborel::backup::BackupTarget;
use turborel::db::{Database, Opened};
use turborel::disk::io::{Durability, FileSystem, OpenMode};
use turborel::disk::store::{Checkpointed, Versions};
use turborel::error::Code;

use super::faults::FaultStore;
use super::{CACHE, fs_of, objects_of, on_store, opened, store_at};
use crate::common::Scratch;
use crate::database::rows;
use crate::logs::{answers, define_kept, fill_kept};

/// The files under `dir` on the operating system's file system, by path
/// within it.
fn local_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else { continue };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path.strip_prefix(dir).unwrap().to_path_buf());
            }
        }
    }
    found
}

/// Verifies: [DESIGN] RULES.md D1530, D1536. A database opened on a store
/// runs with every durable file there, its log, catalog, data file and
/// side files as objects, and nothing local but the files it never syncs.
/// Closed and opened again by another process, it holds what it held.
#[test]
fn a_database_runs_with_its_files_in_the_store() {
    let scratch = Scratch::new("store-runs");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let db = opened(&fs_of(&store), &dir);
    define_kept(&db);
    fill_kept(&db);
    let before = answers(&db);
    assert_eq!(before[0], Ok(vec!["2900,71052.00".into()]));
    db.close().unwrap();
    drop(db);
    for file in local_files(&dir) {
        assert!(file.starts_with("undo") || file.starts_with("tmp"), "{} is local", file.display());
    }
    assert!(objects_of(&*store, &dir).len() > 3, "its files are objects");
    let db = opened(&fs_of(&store), &dir);
    assert_eq!(answers(&db), before);
}

/// Verifies: [DESIGN] RULES.md D1530, D1533, D1536. A database on a store
/// that stops without closing, and whose local disk is then lost whole, is
/// recovered by another process from the store alone. It holds every
/// transaction committed, as each commit was durable in the store before it
/// was acknowledged, and nothing of the one open.
#[test]
fn it_survives_losing_its_local_disk() {
    let scratch = Scratch::new("store-lost-disk");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let crashed = opened(&fs_of(&store), &dir);
    define_kept(&crashed);
    fill_kept(&crashed);
    let s = crashed.session("APP");
    s.run("UPDATE T SET AMT = 2 WHERE K = 3").unwrap();
    s.commit().unwrap();
    let expected = answers(&crashed);
    let open_tx = crashed.session("APP");
    open_tx.run("INSERT INTO T VALUES (8000, 'open', 1)").unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let db = Database::new();
    db.register_engine(Box::new(crate::database::LockingEngine)).unwrap();
    let found = db.open_files(&fs_of(&store), &dir, &turborel::db::OpenOptions::default()).unwrap();
    assert!(matches!(found, Opened::Recovered(_)), "{found:?}");
    assert_eq!(answers(&db), expected);
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T WHERE NAME = 'open'"), Ok(vec![]));
    drop((open_tx, s, crashed));
}

/// Verifies: [DESIGN] RULES.md D1535, D2720. The cache never holds more
/// than its bound once what was written is synced, though the database's
/// files are many times larger, and every read through a cache of one
/// chunk is right. Once each database is closed the cache counts no byte
/// held unsynced.
#[test]
fn the_cache_holds_no_more_than_its_bound() {
    let scratch = Scratch::new("store-cache");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let bound = 1 << 20;
    let fs = on_store(&store, bound);
    let db = opened(&(Arc::new(fs.clone()) as Arc<dyn FileSystem>), &dir);
    define_kept(&db);
    fill_kept(&db);
    db.checkpoint().unwrap();
    assert!(fs.cached_bytes() <= bound, "{} cached of {bound}", fs.cached_bytes());
    let before = answers(&db);
    db.close().unwrap();
    drop(db);
    assert_eq!(fs.unsynced_bytes().unwrap(), (0, 0), "the count of unsynced bytes drifted (D2720)");
    let least = on_store(&store, turborel::disk::store::CHUNK_BYTES);
    let db = opened(&(Arc::new(least.clone()) as Arc<dyn FileSystem>), &dir);
    assert_eq!(answers(&db), before);
    db.checkpoint().unwrap();
    let held = least.cached_bytes();
    assert!(held <= turborel::disk::store::CHUNK_BYTES.max(least.cache_limit()), "{held} cached of one chunk");
    db.close().unwrap();
    drop(db);
    assert_eq!(least.unsynced_bytes().unwrap(), (0, 0), "the count of unsynced bytes drifted (D2720)");
}

/// The bytes of `file` of `fs`, whole.
fn read_all(fs: &dyn FileSystem, file: &Path) -> Vec<u8> {
    let f = fs.open(file, OpenMode::ReadOnly).unwrap();
    let mut out = vec![0; usize::try_from(f.size().unwrap()).unwrap()];
    if !out.is_empty() {
        f.read_exact_at(&mut out, 0).unwrap();
    }
    out
}

/// Verifies: [DESIGN] RULES.md D1530, D1531, D1533, `FileSystem`. A file in
/// a space is read and written at any offset, across chunks, grown with
/// zeros and cut. `CreateNew` refuses a file there and `ReadOnly` refuses
/// writes, with SQLCODE -915. Files are renamed and removed, directories
/// listed and removed. What a sync made durable another process reads,
/// and nothing written after it. A file outside every space is refused.
#[test]
fn the_file_system_keeps_its_contract() {
    let scratch = Scratch::new("store-contract");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&store, CACHE);
    assert_eq!(fs.open(&dir.join("x"), OpenMode::CreateNew).err().map(|e| e.code), Some(Code::Io), "no space");
    fs.create_dir_all(&dir).unwrap();
    assert!(fs.exists(&dir).unwrap());
    let lock = fs.lock(&dir.join("lock")).unwrap();
    fs.create_dir_all(&dir.join("sub/deep")).unwrap();
    let a = fs.open(&dir.join("a"), OpenMode::CreateNew).unwrap();
    assert_eq!(fs.open(&dir.join("a"), OpenMode::CreateNew).err().map(|e| e.code), Some(Code::Io));
    a.write_all_at(b"hello", 0).unwrap();
    a.write_all_at(b"far", 200_000).unwrap();
    let mut gap = [9_u8; 4];
    a.read_exact_at(&mut gap, 100_000).unwrap();
    assert_eq!(gap, [0; 4], "never written reads as zeros");
    assert_eq!(a.size().unwrap(), 200_003);
    a.set_size(70_000).unwrap();
    a.set_size(140_000).unwrap();
    a.read_exact_at(&mut gap, 69_998).unwrap();
    assert_eq!(gap, [0; 4], "cut and grown reads zeros");
    a.sync(Durability::Data).unwrap();
    a.write_all_at(b"later", 0).unwrap();
    let ro = fs.open(&dir.join("a"), OpenMode::ReadOnly).unwrap();
    assert_eq!(ro.write_all_at(b"x", 0).err().map(|e| e.code), Some(Code::Io));
    let b = fs.open(&dir.join("sub/b"), OpenMode::CreateNew).unwrap();
    b.write_all_at(b"bee", 0).unwrap();
    fs.rename(&dir.join("sub/b"), &dir.join("sub/c")).unwrap();
    assert_eq!(fs.read_dir(&dir.join("sub")).unwrap(), [dir.join("sub/c"), dir.join("sub/deep")]);
    b.sync(Durability::Full).unwrap();
    fs.remove_tree(&dir.join("sub/deep")).unwrap();
    fs.sync_dir(&dir).unwrap();

    let other = on_store(&store, CACHE);
    let _taken = other.lock(&dir.join("lock")).unwrap();
    let durable = read_all(&other, &dir.join("a"));
    assert_eq!(durable.len(), 140_000);
    assert_eq!(durable.get(..5), Some(&b"hello"[..]), "the write after the sync is not durable");
    assert_eq!(read_all(&other, &dir.join("sub/c")), b"bee");
    assert!(!other.exists(&dir.join("sub/deep")).unwrap());
    other.remove(&dir.join("sub/c")).unwrap();
    assert!(!other.exists(&dir.join("sub/c")).unwrap());
    drop(lock);
}

/// Verifies: [DESIGN] RULES.md D1534. A second process that claims a space
/// takes it. The first's lock then says it is no longer held, and its next
/// commit is refused with SQLCODE -915, so it never writes over the
/// second's; the second reads what the first had made durable.
#[test]
fn a_newer_claimant_fences_the_older() {
    let scratch = Scratch::new("store-fence");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let first = on_store(&store, CACHE);
    first.create_dir_all(&dir).unwrap();
    let held = first.lock(&dir.join("lock")).unwrap();
    let f = first.open(&dir.join("f"), OpenMode::CreateNew).unwrap();
    f.write_all_at(b"one", 0).unwrap();
    f.sync(Durability::Data).unwrap();
    let second = on_store(&store, CACHE);
    let _taken = second.lock(&dir.join("lock")).unwrap();
    f.write_all_at(b"two", 0).unwrap();
    assert_eq!(f.sync(Durability::Data).err().map(|e| e.code), Some(Code::Io), "fenced");
    assert!(!held.holding().unwrap()(), "no longer held");
    assert_eq!(read_all(&second, &dir.join("f")), b"one");
}

/// Verifies: [DESIGN] RULES.md D1531, D1533, D1544. A store whose reads fail
/// fails the database's reads of what is not cached, as errors, never a
/// panic, and a store that dies fails the commit that needed it: the
/// commit is not acknowledged, and a process opening the store after holds
/// every commit acknowledged before.
#[test]
fn a_failing_store_fails_its_reads_and_commits() {
    let scratch = Scratch::new("store-failing");
    let inner = store_at(&scratch, "store");
    let faulty = FaultStore::new(Arc::clone(&inner));
    let store: Arc<dyn BackupTarget> = faulty.clone();
    let dir = scratch.path("db");
    let db = opened(&fs_of(&store), &dir);
    define_kept(&db);
    fill_kept(&db);
    let expected = answers(&db);
    faulty.die_after(0);
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (9000, 'lost', 1)").unwrap();
    assert!(s.commit().is_err(), "a commit the store did not make durable is not acknowledged");
    drop((s, db));
    let db = opened(&fs_of(&inner), &dir);
    assert_eq!(answers(&db), expected);
    db.close().unwrap();
    drop(db);
    let faulty = FaultStore::new(Arc::clone(&inner));
    let store: Arc<dyn BackupTarget> = faulty.clone();
    let db = opened(&fs_of(&store), &dir);
    faulty.fail_reads(true);
    let failed = rows(&db.session("APP"), "SELECT COUNT(*), SUM(AMT) FROM T");
    faulty.fail_reads(false);
    assert!(failed.is_err() || failed == expected[0], "a read fails or is cached");
}

/// The bytes of a leaf's chunks, 64 MiB.
const LEAF_BYTES: u64 = turborel::disk::store::LEAF_CHUNKS * 65_536;

/// Verifies: [DESIGN] RULES.md D1532, D1533, D1631. A file of 2^20 + 1
/// leaves, 64 TiB written sparsely, is named through a root of three
/// levels. Once synced, a write to one chunk of it syncs by putting that
/// chunk, its leaf, one node of each level between, the root and the
/// manifest, never a root naming every leaf. A sweep then keeps every
/// node the tree names, as another process reads what was written at each
/// end and between.
#[test]
fn a_file_of_a_million_leaves_syncs_one_node_a_level() {
    let scratch = Scratch::new("store-levels");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let fs = on_store(&store, CACHE);
    fs.create_dir_all(&dir).unwrap();
    let lock = fs.lock(&dir.join("lock")).unwrap();
    let far = (1 << 20) * LEAF_BYTES + 5;
    let file = fs.open(&dir.join("big"), OpenMode::CreateNew).unwrap();
    file.write_all_at(b"first", 0).unwrap();
    file.write_all_at(b"far", far).unwrap();
    file.sync(Durability::Full).unwrap();
    let before = objects_of(&*store, &dir).len();
    let between = far - 3 * LEAF_BYTES;
    file.write_all_at(b"again", between).unwrap();
    file.sync(Durability::Full).unwrap();
    assert_eq!(objects_of(&*store, &dir).len() - before, 6, "a chunk, a leaf, two nodes, a root and a manifest");
    let (streams, image) = (Vec::new(), vec![1]);
    let checkpoint = Checkpointed { through: 1, start: 1, streams, wall: 0, highest_id: 0, highest_timestamp: 0, image, retain: 0, now: 0 };
    fs.checkpointed(&dir, &checkpoint).unwrap();
    drop((file, lock));
    let other = on_store(&store, CACHE);
    let _taken = other.lock(&dir.join("lock")).unwrap();
    let read = other.open(&dir.join("big"), OpenMode::ReadOnly).unwrap();
    for (at, expected) in [(0, &b"first"[..]), (between, b"again"), (far, b"far")] {
        let mut got = vec![0; expected.len()];
        read.read_exact_at(&mut got, at).unwrap();
        assert_eq!(got, expected, "at {at}");
    }
    assert_eq!(read.size().unwrap(), far + 3);
}
