//! Unit tests of a catalog switch stopped at each of its steps, as a
//! process killed there leaves its files, then opened again (RULES.md
//! D3630, R-TEST-1, R-TEST-7).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::super::{CatalogFile, CatalogFiles, name};
use super::{DIR, formats, hash};
use crate::db::stores::{CatalogStorage, CatalogStore, StorePlace};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::error::{Code, Result, SqlError};

/// Where a test stops the process. A step is a call that changes a file or
/// a directory. The step numbered `at`, counted from when it is set, fails
/// and so does every later one, as nothing runs after a kill.
#[derive(Default)]
struct Kill {
    at: AtomicUsize,
    taken: AtomicUsize,
    armed: AtomicBool,
}

impl Kill {
    /// Whether the next step may run, counting it.
    fn step(&self) -> Result<()> {
        if !self.armed.load(Ordering::Acquire) {
            return Ok(());
        }
        let n = self.taken.fetch_add(1, Ordering::AcqRel);
        if n >= self.at.load(Ordering::Acquire) {
            return Err(SqlError::new(Code::Io, "[DESIGN] the test killed the process here"));
        }
        Ok(())
    }
}

/// A file system in memory whose steps stop at a kill (`Kill`).
#[derive(Default)]
struct Killing {
    files: MemoryFileSystem,
    kill: Arc<Kill>,
}

impl Killing {
    /// Stops the process at the `at`th step from now.
    fn kill_at(&self, at: usize) {
        self.kill.at.store(at, Ordering::Release);
        self.kill.taken.store(0, Ordering::Release);
        self.kill.armed.store(true, Ordering::Release);
    }

    /// Starts the process again over the files the kill left.
    fn revive(&self) {
        self.kill.armed.store(false, Ordering::Release);
    }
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
        self.kill.step()?;
        self.inner.write_all_at(data, offset)
    }
    fn size(&self) -> Result<u64> {
        self.inner.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.kill.step()?;
        self.inner.set_size(size)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.kill.step()?;
        self.inner.sync(durability)
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
}

impl FileSystem for Killing {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if mode == OpenMode::CreateNew {
            self.kill.step()?;
        }
        Ok(Box::new(KillingFile { inner: self.files.open(path, mode)?, kill: Arc::clone(&self.kill) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.kill.step()?;
        self.files.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.files.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.kill.step()?;
        self.files.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.kill.step()?;
        self.files.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.files.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.files.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.kill.step()?;
        self.files.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.files.lock(path)
    }
}

/// The records a catalog holds before the switch, which is
/// CATALOG.COMPACT_AFTER_IMAGES in these tests.
const BEFORE: usize = 2;

/// What a kill at step `at` of a switch left. It is the file system, the
/// size of the new file then if it was made, and whether the record the
/// switch wrote was written whole, untouched by the kill.
fn killed_at(at: usize) -> (Arc<Killing>, Option<u64>, bool) {
    let fs = Arc::new(Killing::default());
    fs.create_dir_all(Path::new(DIR)).unwrap();
    let files: Arc<dyn FileSystem> = fs.clone();
    let store = CatalogFile::create(files, Path::new(DIR).to_path_buf(), (hash(), Pipeline::none())).unwrap();
    store.record(b"one", BEFORE).unwrap();
    store.record(b"two", BEFORE).unwrap();
    fs.kill_at(at);
    let whole = store.record(b"three", BEFORE).is_ok();
    drop(store);
    fs.revive();
    let new = Path::new(DIR).join(name(1));
    let size = fs.exists(&new).unwrap().then(|| fs.open(&new, OpenMode::ReadOnly).unwrap().size().unwrap());
    (fs, size, whole)
}

/// Verifies: [DESIGN] RULES.md D3630, D25. A switch to the other catalog
/// file is stopped at each of its steps in turn, as a process killed there
/// leaves its files. Each opens again. The record before the switch stands
/// until the new file holds the switch's record whole, which then stands
/// at every later step. One file is left, and it takes records again. A
/// kill once the new file was made and before its header was written
/// leaves it empty, which is among the steps.
///
/// Regression test (R-TEST-7). A switch killed with the new file empty or
/// shorter than a header left a catalog that never opened again, refused
/// as SQLCODE -916.
#[test]
fn a_switch_killed_at_each_step_opens_again() {
    let (mut steps, mut newer, mut empty) = (0_usize, false, false);
    loop {
        let (fs, size, whole) = killed_at(steps);
        if whole {
            break;
        }
        empty |= size == Some(0);
        let files: Arc<dyn FileSystem> = fs.clone();
        let store = CatalogFiles.open(&StorePlace::new(&files, Path::new(DIR), &formats())).unwrap().unwrap();
        let last = store.last().unwrap();
        assert!(last == b"two" || last == b"three", "step {steps}: {last:?}");
        assert!(!newer || last == b"three", "step {steps}: the switch's record stood at an earlier step");
        newer = last == b"three";
        let left = (0..2).filter(|which| files.exists(&Path::new(DIR).join(name(*which))).unwrap()).count();
        assert_eq!(left, 1, "step {steps}: the other file is removed");
        store.record(b"four", BEFORE).unwrap();
        drop(store);
        let again = CatalogFiles.open(&StorePlace::new(&files, Path::new(DIR), &formats())).unwrap().unwrap();
        assert_eq!(again.last().as_deref(), Some(&b"four"[..]), "step {steps}");
        steps = steps.saturating_add(1);
    }
    assert!(empty, "a kill left the new file empty");
    assert!(newer, "a kill left the switch's record standing");
    assert!(steps >= 7, "the switch's steps were each killed: {steps}");
}
