//! A crash amid writes of many rows of one geometry (RULES.md D2752,
//! D1497). Recovery mends the index, its overflow tree among it, and it
//! then holds what a new build of the same definition holds.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::db::{Database, OpenOptions, Opened};
use crate::disk::io::{DiskFile, FileLock, FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;

/// A file system in memory as the system is once a database's opener has
/// crashed. Its lock stands against no later opener, who takes it, and an
/// opener holds it while no later one has taken it, so the crashed
/// database's session, kept to the reopen, is fenced from the files.
#[derive(Default)]
struct AfterCrash(MemoryFileSystem, Arc<AtomicU64>);

impl FileSystem for AfterCrash {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        self.0.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.0.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.0.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.0.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.0.remove_tree(path)
    }
    fn discard(&self, path: &Path) {
        self.0.discard(path);
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.0.create_dir_all(path)
    }
    fn create_dir_durably(&self, path: &Path) -> Result<()> {
        self.0.create_dir_durably(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.0.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.0.sync_dir(path)
    }
    fn lock(&self, _path: &Path) -> Result<FileLock> {
        let takings = Arc::clone(&self.1);
        let taking = takings.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        Ok(FileLock::taken_over((), Arc::new(move || takings.load(Ordering::Acquire) == taking)))
    }
}

/// The database kept in `dir` of `fs`, checkpointed only when asked.
fn open(fs: &Arc<dyn FileSystem>, dir: &Path) -> (Database, Opened) {
    let number = |n: i64| Value::Exact(Decimal::new(i128::from(n), 0));
    let db = Database::new();
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("ON".into())).unwrap();
    let opened = db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
    (db, opened)
}

/// Everything index `name` holds, and its invariants found broken.
fn contents(db: &Database, name: &str) -> crate::index::Contents {
    Arc::clone(db.snapshot().unwrap().index_of(name).unwrap()).contents().unwrap()
}

/// Verifies: [DESIGN] D2752, D1497. A database stops without closing
/// amid writes of one point by hundreds of rows. Some were checkpointed,
/// more committed after, some deleted and moved, and more inserted and
/// deleted by a transaction left open to the crash, its changes in a
/// second checkpoint's pages. Reopened, the open transaction's changes are
/// undone, and the index holds the same entries as one built by CREATE
/// INDEX of the same definition, with no invariant of its duplicated
/// rectangle broken, and its look ups find each row the table holds at
/// the point.
#[test]
fn a_crash_amid_writes_of_one_geometry_mends_as_a_build() {
    let fs: Arc<dyn FileSystem> = Arc::new(AfterCrash::default());
    let dir = Path::new("/crashed");
    let (crashed, _) = open(&fs, dir);
    crashed.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL, G GEOMETRY(0))").unwrap();
    crashed.create_index("T_G", "APP.T", &["G"], "rtree").unwrap();
    let s = crashed.session("APP");
    for k in 0_u32..60 {
        s.run(&format!("INSERT INTO T VALUES ({k}, ST_POINT(5, 5))")).unwrap();
        s.run(&format!("INSERT INTO T VALUES ({}, ST_POINT({k}, 9))", 1_000_u32.saturating_add(k))).unwrap();
    }
    s.commit().unwrap();
    crashed.checkpoint().unwrap();
    for k in 60_u32..400 {
        s.run(&format!("INSERT INTO T VALUES ({k}, ST_POINT(5, 5))")).unwrap();
    }
    s.commit().unwrap();
    s.run("DELETE FROM T WHERE K < 30").unwrap();
    s.run("UPDATE T SET G = ST_POINT(7, 7) WHERE K BETWEEN 100 AND 150").unwrap();
    s.commit().unwrap();
    for k in 400_u32..500 {
        s.run(&format!("INSERT INTO T VALUES ({k}, ST_POINT(5, 5))")).unwrap();
    }
    s.run("DELETE FROM T WHERE K BETWEEN 200 AND 250").unwrap();
    crashed.checkpoint().unwrap();
    // The session is kept past the reopen, as dropped it would end its
    // transaction before the crash.
    drop(crashed);
    let (db, opened) = open(&fs, dir);
    assert!(matches!(&opened, Opened::Recovered(report) if report.undone > 0), "{opened:?}");
    let (entries, at_point) = (430_usize, 319_usize);
    db.create_index("T_G_BUILT", "APP.T", &["G"], "rtree").unwrap();
    let (mended, built) = (contents(&db, "T_G"), contents(&db, "T_G_BUILT"));
    assert!(mended.broken.is_empty() && built.broken.is_empty(), "{:?} {:?}", mended.broken, built.broken);
    assert_eq!(mended.entries, built.entries);
    assert_eq!(mended.entries.len(), entries, "rows at two points, and 60 apart");
    let index = Arc::clone(db.snapshot().unwrap().index_of("T_G").unwrap());
    let point = Key(vec![crate::geometry::Geometry::from_wkt("POINT (5 5)", 0).unwrap().to_value()]);
    assert_eq!(index.rows(&point).unwrap().len(), at_point, "the rows still at (5 5)");
    drop((s, db));
}
