//! A database's making stopped at each of its steps, as a process killed
//! or a machine that lost its power there leaves its directory, then
//! opened again (RULES.md D4318). The making opens again whole whatever
//! step it stopped at, for a database kept alone, one following, and a
//! member that keeps its group's journal in its directory. A database made
//! whole whose log is then gone is still refused.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{FileLogOptions, Lsn};
use turborel::threads::JobPolicy;
use turborel_replication::driver::{Inbox, Retention, Ticks, Unwatched};
use turborel_replication::{GroupLogs, Joined, Make, ReplicaId, WholeFiles};
use turborel_test_support::database::rows;
use turborel_test_support::volatile::VolatileFileSystem;

use crate::common::{config, make_vr};
use crate::restart::{Alone, Stepping};

/// The database's directory.
const DIR: &str = "/db";

/// Fewer steps than any making takes, so a test that stopped none is told.
const FEWEST: usize = 10;

/// Where the process is stopped. A step is a call that changes a file or a
/// directory. Step `at` fails and so does every later one, as nothing runs
/// after a kill, the removal of a file half made among them. A write it
/// stops writes its first half if `torn`.
struct Kill {
    at: usize,
    torn: bool,
    taken: AtomicUsize,
}

impl Kill {
    /// Takes a step, or gives its number past the kill, 0 for the step
    /// stopped.
    fn step(&self) -> std::result::Result<(), usize> {
        let n = self.taken.fetch_add(1, Ordering::SeqCst);
        n.checked_sub(self.at).map_or(Ok(()), Err)
    }

    /// `step`, failing as the kill does.
    fn stepped(&self) -> Result<()> {
        self.step().map_err(|_| killed())
    }
}

/// The failure of a step that a kill stopped.
fn killed() -> SqlError {
    SqlError::new(Code::Io, "[TOOL] the test killed the process here")
}

/// A file system whose steps stop at a kill.
struct Killing {
    files: Arc<dyn FileSystem>,
    kill: Arc<Kill>,
}

/// A file of a `Killing` file system.
struct KillingFile {
    inner: Box<dyn DiskFile>,
    kill: Arc<Kill>,
}

impl DiskFile for KillingFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.inner.read_at(buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        match self.kill.step() {
            Ok(()) => self.inner.write_all_at(data, offset),
            Err(past) => {
                if past == 0 && self.kill.torn {
                    self.inner.write_all_at(&data[..data.len().div_euclid(2)], offset)?;
                }
                Err(killed())
            }
        }
    }
    fn size(&self) -> Result<u64> {
        self.inner.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.kill.stepped()?;
        self.inner.set_size(size)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.kill.stepped()?;
        self.inner.sync(durability)
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
}

impl FileSystem for Killing {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if mode == OpenMode::CreateNew {
            self.kill.stepped()?;
        }
        Ok(Box::new(KillingFile { inner: self.files.open(path, mode)?, kill: Arc::clone(&self.kill) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.kill.stepped()?;
        self.files.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.files.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.kill.stepped()?;
        self.files.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.kill.stepped()?;
        self.files.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.kill.stepped()?;
        self.files.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.files.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.kill.stepped()?;
        self.files.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.files.lock(path)
    }
}

/// How a database is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Alone, to serve.
    Alone,
    /// Following a log of its own files.
    Following,
    /// A new member of a group that runs, its journal in its directory.
    Member,
}

/// A database in `DIR` of `fs`, opened as `kept` says.
fn opened(fs: &Arc<dyn FileSystem>, kept: Kept) -> Result<Database> {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual)?;
    let dir = Path::new(DIR);
    match kept {
        Kept::Alone => {
            db.open_files(fs, dir, &OpenOptions::default())?;
        }
        Kept::Following => {
            assert_eq!(db.open_following(fs, dir, &OpenOptions::default())?, Lsn(0), "it holds nothing yet");
        }
        Kept::Member => {
            let joined = Joined {
                transport: Arc::new(Alone),
                inbox: Arc::<Inbox>::default(),
                ticker: Arc::new(Ticks::every(std::time::Duration::from_millis(1_u64))),
                wait: Arc::new(Stepping),
                watch: Arc::new(Unwatched),
                transfer: Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/transfer"))),
            };
            // A member that joins is made from its journal, never anew.
            let anew = Arc::new(Mutex::new(false));
            let told = Arc::clone(&anew);
            let make: Make = Arc::new(move |of, replica, held| {
                *told.lock().unwrap() |= held.is_none();
                Ok(make_vr(of, replica, held))
            });
            let retention = Retention { bytes: u64::MAX };
            let logs = GroupLogs::in_files(FileLogOptions::default(), (&config(3_u32), ReplicaId(3_u32)), make, (joined, retention), false);
            db.set_log_storage(Box::new(logs))?;
            assert_eq!(db.open_following(fs, dir, &OpenOptions::default())?, Lsn(0), "it holds nothing yet");
            assert!(!*anew.lock().unwrap(), "its consensus recovers from its group");
        }
    }
    Ok(db)
}

/// Whether the database of `fs`, opened as `kept` says after its making
/// was stopped at step `at`, opens whole, and again once closed. One kept
/// alone takes a row and keeps it.
fn opens_whole(fs: &Arc<dyn FileSystem>, kept: Kept, at: usize) {
    let again = || opened(fs, kept).unwrap_or_else(|e| panic!("{kept:?}, stopped at step {at}: {e}"));
    let db = again();
    if kept == Kept::Alone {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
        let s = db.session("APP");
        s.run("INSERT INTO T VALUES (1)").unwrap();
        s.commit().unwrap();
        drop(s);
        // Left without a close, as a kill leaves it.
        drop(db);
        let db = again();
        assert_eq!(rows(&db.session("APP"), "SELECT K FROM T"), Ok(vec!["1".to_owned()]), "{kept:?}, stopped at step {at}");
        db.close().unwrap();
    } else {
        db.close().unwrap();
    }
    drop(again());
}

/// The making of a database kept as `kept` says, stopped at each of its
/// steps in turn, until it is made whole, and opened again each time. A
/// machine that lost its power if `lost` keeps only what was synced, and
/// else a write stopped is torn if `torn`.
fn stopped_at_each_step(kept: Kept, lost: bool, torn: bool) {
    for at in 0.. {
        let volatile = Arc::new(VolatileFileSystem::new());
        let files: Arc<dyn FileSystem> =
            if lost { Arc::<VolatileFileSystem>::clone(&volatile) } else { Arc::new(MemoryFileSystem::new()) };
        let kill = Arc::new(Kill { at, torn, taken: AtomicUsize::new(0) });
        let killing: Arc<dyn FileSystem> = Arc::new(Killing { files: Arc::clone(&files), kill });
        let made = opened(&killing, kept).map(drop).is_ok();
        drop(killing);
        if lost {
            volatile.crash().unwrap();
        }
        opens_whole(&files, kept, at);
        if made {
            assert!(at > FEWEST, "{kept:?} was made in {at} steps");
            return;
        }
    }
}

/// Verifies: [DESIGN] RULES.md D4318, D1641, D3630, D25. A database's
/// making stopped at each of its steps by a kill, a write whole or torn
/// there, or by a machine's loss of its power, opens again and works,
/// for a database kept alone and one following.
///
/// Regression test (R-TEST-7). Stopped after its first image was recorded
/// and before its log was made, it was refused as holding a catalog and no
/// log, SQLCODE -910, at every start. Stopped before its catalog file's
/// header was whole, it was refused as no block file, SQLCODE -916.
#[test]
fn a_database_whose_making_was_stopped_at_any_step_opens() {
    for kept in [Kept::Alone, Kept::Following] {
        stopped_at_each_step(kept, false, false);
        stopped_at_each_step(kept, false, true);
        stopped_at_each_step(kept, true, false);
    }
}

/// Verifies: [DESIGN] RULES.md D4318, D57. A member joining a group, its
/// making stopped at each of its steps as above, opens again, holding
/// nothing, its consensus recovering from its group.
///
/// Regression test (R-TEST-7). A member killed as it was first started was
/// refused at every start after, until its directory was removed.
#[test]
fn a_member_whose_making_was_stopped_at_any_step_opens() {
    stopped_at_each_step(Kept::Member, false, false);
    stopped_at_each_step(Kept::Member, false, true);
    stopped_at_each_step(Kept::Member, true, false);
}

/// Verifies: [DESIGN] RULES.md D4318, D25, R-TEST-8. A database made
/// whole, closed or stopped, whose log is then gone is refused, SQLCODE
/// -910, and no log is made there, though it holds no table. So is one
/// whose log's only segment is cut to nothing.
#[test]
fn a_database_made_whole_whose_log_is_gone_is_refused() {
    for kept in [Kept::Alone, Kept::Following, Kept::Member] {
        for (closed, cut) in [(true, false), (false, false), (true, true)] {
            let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
            let db = opened(&fs, kept).unwrap();
            if closed {
                db.close().unwrap();
            }
            drop(db);
            let log = Path::new(DIR).join("log");
            for segment in fs.read_dir(&log).unwrap() {
                if cut {
                    fs.open(&segment, OpenMode::ReadWrite).unwrap().set_size(0).unwrap();
                } else {
                    fs.remove(&segment).unwrap();
                }
            }
            let refused = opened(&fs, kept).err().map(|e| (e.code, e.msg)).expect("refused");
            assert!(refused.0 == Code::Api && refused.1.contains("finds no log"), "{kept:?}: {refused:?}");
            assert!(fs.read_dir(&log).unwrap().is_empty(), "{kept:?}: no log made");
        }
    }
}
