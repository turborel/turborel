//! Statements while a database whose disk filled is opened again in place
//! (RULES.md D3820, D3827). Until its log is opened again into it, its
//! state holds no log, so a commit made on it would be told done and kept
//! nowhere. A session's statement is refused there, whether its session
//! was begun in the service ended or in the one being opened, and the
//! opening's own sessions are served. The disk holds the opening at each
//! write it makes, so a statement is tried at each such point, and a test
//! hook holds a statement between asking its service and taking its
//! state, so the opening runs there.

use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use turborel::db::{Database, OpenOptions, Opened};
use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::value::Value;

use crate::common::rows;
use full::FullDisk;

/// A disk that fills and is freed, written once in `support/` (RULES.md R-TEST-10).
#[path = "../../support/src/full.rs"]
mod full;

/// Where the database is kept on its disk.
const DIR: &str = "/db";

/// How long a test waits for a statement tried on another thread before
/// taking it as hung.
const HANG: Duration = Duration::from_secs(30);

/// What the disk runs on the thread opening the database as it writes.
type Step = Box<dyn FnMut() + Send>;

/// The thread a disk holds as it writes, and what it runs then.
#[derive(Default)]
struct Hold {
    opener: Mutex<Option<ThreadId>>,
    step: Mutex<Option<Step>>,
}

impl Hold {
    /// Runs the step if this thread is the one held.
    fn held(&self) {
        if *self.opener.lock().unwrap() != Some(thread::current().id()) {
            return;
        }
        if let Some(step) = self.step.lock().unwrap().as_mut() {
            step();
        }
    }
}

/// A file system in memory that holds one thread at each write it makes.
struct Holding {
    inner: MemoryFileSystem,
    hold: Arc<Hold>,
}

/// A file of a `Holding` file system.
struct HoldingFile {
    inner: Box<dyn DiskFile>,
    hold: Arc<Hold>,
}

impl FileSystem for Holding {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let inner = self.inner.open(path, mode)?;
        Ok(Box::new(HoldingFile { inner, hold: Arc::clone(&self.hold) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.inner.remove_tree(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<std::path::PathBuf>> {
        self.inner.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.inner.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.inner.lock(path)
    }
}

impl DiskFile for HoldingFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.inner.read_at(buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.hold.held();
        self.inner.write_all_at(data, offset)
    }
    fn size(&self) -> Result<u64> {
        self.inner.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.inner.set_size(size)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.inner.sync(durability)
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
}

/// A disk that fills, holding writes as `hold` says, and a database made
/// on it holding 1 in T, its jobs run when asked.
fn made(hold: &Arc<Hold>) -> (Arc<FullDisk>, Database) {
    let holding: Arc<dyn FileSystem> = Arc::new(Holding { inner: MemoryFileSystem::new(), hold: Arc::clone(hold) });
    let disk = Arc::new(FullDisk::over(holding));
    let fs: Arc<dyn FileSystem> = disk.clone();
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    assert_eq!(db.open_files(&fs, Path::new(DIR), &OpenOptions::default()).unwrap(), Opened::Created);
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    insert(&db, 1).unwrap();
    (disk, db)
}

/// Inserts `k` into T in a session of its own and commits it.
fn insert(db: &Database, k: u32) -> std::result::Result<(), SqlError> {
    let s = db.session("APP");
    s.run(&format!("INSERT INTO T VALUES ({k})"))?;
    s.commit()
}

/// T's keys.
fn keys(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap()
}

/// Fills `disk` under `db` so a commit fails and its changes stop
/// (SQLCODE -915), then frees it.
fn stopped(disk: &FullDisk, db: &Database) {
    disk.fill(true);
    assert!(insert(db, 999).is_err(), "the commit fails on a full disk");
    assert!(db.log_failure().is_some());
    disk.fill(false);
}

/// Whether `outcome` is a statement's refusal as its database is being
/// opened again (SQLCODE -919, SQLSTATE 08T02).
fn being_opened(outcome: &std::result::Result<(), SqlError>) -> bool {
    outcome.as_ref().err().is_some_and(|e| e.code == Code::Connection && e.sqlstate() == SqlState::REOPENING)
}

/// Verifies: [DESIGN] RULES.md D3827. A database whose disk filled is
/// opened again in place, held at each write the opening makes, and at
/// each a session begun then on another thread inserts and commits. Each
/// is refused, as stopped before the service ends and as being opened
/// again after, and none is told done. So no commit is lost: once its disk
/// fills and it is opened again a second time, it holds what it was told
/// committed. Regression test (R-TEST-7). Before, a statement took the
/// state of the database being opened, which held no log, and its commit
/// was told done and lost at the next opening.
#[test]
fn no_commit_is_told_done_while_its_database_is_opened_again() {
    let hold = Arc::new(Hold::default());
    let (disk, db) = made(&hold);
    stopped(&disk, &db);
    let tried = Arc::new(Mutex::new(Vec::new()));
    let (on, seen) = (db.clone(), Arc::clone(&tried));
    *hold.step.lock().unwrap() = Some(Box::new(move || {
        let k = 100 + u32::try_from(seen.lock().unwrap().len()).unwrap();
        let (tell, told) = channel();
        let db = on.clone();
        thread::spawn(move || tell.send(insert(&db, k)).unwrap());
        let outcome = told.recv_timeout(HANG).map_err(|_| SqlError::new(Code::Api, "[TOOL] hung"));
        seen.lock().unwrap().push((k, outcome.and_then(|done| done)));
    }));
    *hold.opener.lock().unwrap() = Some(thread::current().id());
    assert!(db.reopen_if_stopped().unwrap(), "opened again once the disk has room");
    *hold.opener.lock().unwrap() = None;
    let tried = std::mem::take(&mut *tried.lock().unwrap());
    let done: Vec<String> = tried.iter().filter(|(_, outcome)| outcome.is_ok()).map(|(k, _)| k.to_string()).collect();
    insert(&db, 2).unwrap();
    stopped(&disk, &db);
    assert!(db.reopen_if_stopped().unwrap(), "opened again a second time");
    let kept = keys(&db);
    assert!(done.iter().all(|k| kept.contains(k)), "commits told done {done:?}, kept {kept:?}");
    assert_eq!(kept, ["1", "2"]);
    assert!(tried.iter().any(|(_, outcome)| being_opened(outcome)), "tried while being opened: {tried:?}");
    for (k, outcome) in &tried {
        let stopped_before = outcome.as_ref().err().is_some_and(|e| e.code == Code::Io);
        assert!(stopped_before || being_opened(outcome), "{k}: {outcome:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D57, D3827. A session begun before its
/// database whose disk filled is opened again asks its service as its
/// statement begins, and is held there while the database is opened again
/// on another thread. Taking the state then, of the later service, it is
/// refused as of a service ended (SQLSTATE 08006), and the database holds
/// nothing of it. Regression test (R-TEST-7). Before, the service was
/// asked only before the state was taken, so the statement ran in the
/// later service.
#[test]
fn a_session_of_the_service_ended_takes_no_state_of_the_next() {
    let (disk, db) = made(&Arc::default());
    stopped(&disk, &db);
    let s = db.session("APP");
    let opener = db.clone();
    Database::pause_next_statement(Box::new(move || {
        let reopened = thread::spawn(move || opener.reopen_if_stopped()).join().unwrap();
        assert!(reopened.unwrap(), "opened again once the disk has room");
    }));
    let refused = s.run("INSERT INTO T VALUES (7)").err().expect("refused");
    assert_eq!((refused.code, refused.sqlstate()), (Code::Connection, SqlState::CONNECTION_FAILURE), "{refused}");
    assert_eq!(keys(&db), ["1"]);
    insert(&db, 8).unwrap();
    assert_eq!(keys(&db), ["1", "8"]);
}
