//! Tests of a hash index whose file's reads fail, so an insert fails
//! before its entry is added.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::disk::encoding::Pipeline;
use crate::disk::io::{DiskFile, FileLock, FileSystem, OpenMode};
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::hash::crc::{CRC32_ISCSI, Crc};

/// A file of `inner` whose next reads fail, as many as `fail` counts.
struct FailingFile {
    inner: Box<dyn DiskFile>,
    fail: Arc<AtomicUsize>,
}

impl DiskFile for FailingFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        if self.fail.load(Ordering::SeqCst) > 0 {
            self.fail.fetch_sub(1, Ordering::SeqCst);
            return Err(SqlError::new(Code::Io, "[DESIGN] a read fails, as the test asks"));
        }
        self.inner.read_at(buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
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

/// A file system in memory whose files' reads fail as `fail` counts.
struct FailingFiles {
    inner: MemoryFileSystem,
    fail: Arc<AtomicUsize>,
}

impl FileSystem for FailingFiles {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        Ok(Box::new(FailingFile { inner: self.inner.open(path, mode)?, fail: Arc::clone(&self.fail) }))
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
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.inner.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.inner.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.inner.lock(path)
    }
}

/// Verifies: [DESIGN] RULES.md D522. An insert counts its entry only once
/// the entry is held. In a pool of one frame the bucket's page is read
/// back to be written, the read fails, and the insert fails with no entry
/// added and none counted. Once reads work an insert adds and counts one.
#[test]
fn a_failed_insert_counts_no_entry() {
    let budget = MemoryBudget::new(usize::MAX);
    let fail = Arc::new(AtomicUsize::new(0));
    let fs = FailingFiles { inner: MemoryFileSystem::new(), fail: Arc::clone(&fail) };
    let hash = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Arc::new(Pager::create(&fs, Path::new("/hash"), hash, Pipeline::none(), 8192).unwrap());
    let pool = Arc::new(BufferPool::in_budget(&budget, (8192, 8192), "a pool of one frame").unwrap());
    let file = pool.add_pager(pager);
    let index = Arc::<dyn Index>::from(HashMethod::new(pool, file).create(&[CODE]).unwrap());
    let k = Key(vec![Value::Char("K".into())]);
    fail.store(1, Ordering::SeqCst);
    let error = index.insert(k.clone(), 1).unwrap_err();
    assert_eq!((error.code, fail.load(Ordering::SeqCst)), (Code::Io, 0), "the read of its bucket failed: {error}");
    assert_eq!((index.rows(&k).unwrap(), index.sizes().entries), (Vec::new(), Some(0)));
    index.insert(k.clone(), 2).unwrap();
    assert_eq!((index.rows(&k).unwrap(), index.sizes().entries), (vec![2], Some(1)));
}
