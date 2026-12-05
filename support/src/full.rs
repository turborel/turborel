//! \[TOOL\] A file system, in memory or over another, whose disk fills up
//! and is freed again as a test says (RULES.md D25, D57, D1429). While full, what would take
//! space fails as a full disk refuses it, of I/O (SQLCODE -915). That is a
//! file made, a directory made, a file grown, and any write, as a file
//! system that writes each block anew refuses one over bytes a file holds
//! too. A read, a sync and a removal still succeed. One made `capped`
//! refuses as STORAGE.MAX_BYTES refuses a write instead, of a limit on
//! resources (SQLCODE -918, SQLSTATE 53100, RULES.md D3642).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};

/// \[TOOL\] A file system that a test fills and frees: see the module's
/// documentation.
pub struct FullDisk {
    inner: Arc<dyn FileSystem>,
    full: Arc<Fill>,
}

/// Whether a disk is full, and whether it refuses as a storage limit does.
#[derive(Default)]
struct Fill {
    full: AtomicBool,
    capped: bool,
}

/// An empty disk in memory, with room.
impl Default for FullDisk {
    fn default() -> FullDisk {
        FullDisk::over(Arc::new(MemoryFileSystem::new()))
    }
}

/// A file of a `FullDisk`.
struct FullFile {
    inner: Box<dyn DiskFile>,
    full: Arc<Fill>,
}

impl FullDisk {
    /// An empty disk in memory, with room.
    pub fn new() -> FullDisk {
        FullDisk::default()
    }

    /// `inner`, filled and freed as the test says, with room for now.
    pub fn over(inner: Arc<dyn FileSystem>) -> FullDisk {
        FullDisk { inner, full: Arc::default() }
    }

    /// An empty disk in memory, with room, that refuses as STORAGE.MAX_BYTES
    /// refuses a write once filled, of a limit on resources (SQLCODE -918,
    /// SQLSTATE 53100), not of I/O.
    pub fn capped() -> FullDisk {
        let full = Arc::new(Fill { full: AtomicBool::new(false), capped: true });
        FullDisk { inner: Arc::new(MemoryFileSystem::new()), full }
    }

    /// Fills the disk, or frees it, as `full` says.
    pub fn fill(&self, full: bool) {
        self.full.full.store(full, Ordering::SeqCst);
    }

    /// Refuses what takes space while the disk is full.
    fn room(&self) -> Result<()> {
        room(&self.full)
    }
}

/// Refuses what takes space while `fill` is full, as a full disk does, or
/// as a storage limit does if it is capped.
fn room(fill: &Fill) -> Result<()> {
    if !fill.full.load(Ordering::SeqCst) {
        return Ok(());
    }
    if fill.capped {
        let why = "[TOOL] injected: the write would leave the files past STORAGE.MAX_BYTES";
        return Err(SqlError::new(Code::Resources, why).with_state(SqlState::DISK_FULL));
    }
    Err(SqlError::new(Code::Io, "[TOOL] injected: no space left on device"))
}

impl FileSystem for FullDisk {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if mode == OpenMode::CreateNew {
            self.room()?;
        }
        let inner = self.inner.open(path, mode)?;
        Ok(Box::new(FullFile { inner, full: Arc::clone(&self.full) }))
    }

    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)
    }

    /// A rename takes no space, so a full disk does it.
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
        if !self.inner.exists(path)? {
            self.room()?;
        }
        self.inner.create_dir_all(path)
    }

    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.inner.read_dir(path)
    }

    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.inner.sync_dir(path)
    }

    fn lock(&self, path: &Path) -> Result<FileLock> {
        if !self.inner.exists(path)? {
            self.room()?;
        }
        self.inner.lock(path)
    }
}

impl FullFile {
    /// Refuses growing the file to `end` while the disk is full.
    fn grows_to(&self, end: u64) -> Result<()> {
        if end > self.inner.size()? {
            room(&self.full)?;
        }
        Ok(())
    }
}

impl DiskFile for FullFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.inner.read_at(buf, offset)
    }

    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        room(&self.full)?;
        self.inner.write_all_at(data, offset)
    }

    fn size(&self) -> Result<u64> {
        self.inner.size()
    }

    fn set_size(&self, size: u64) -> Result<()> {
        self.grows_to(size)?;
        self.inner.set_size(size)
    }

    fn sync(&self, durability: Durability) -> Result<()> {
        self.inner.sync(durability)
    }

    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1429. Full, the disk refuses a file made, a
    /// write and a file grown, of I/O, and takes a file cut. Freed, it
    /// takes them again.
    #[test]
    fn a_full_disk_refuses_what_takes_space() {
        let fs = FullDisk::new();
        fs.create_dir_all(Path::new("/d")).unwrap();
        let file = fs.open(Path::new("/d/f"), OpenMode::CreateNew).unwrap();
        file.write_all_at(b"four", 0).unwrap();
        fs.fill(true);
        assert_eq!(fs.open(Path::new("/d/g"), OpenMode::CreateNew).err().map(|e| e.code), Some(Code::Io));
        assert_eq!(file.write_all_at(b"FOUR", 0).err().map(|e| e.code), Some(Code::Io));
        assert_eq!(file.set_size(8_u64).err().map(|e| e.code), Some(Code::Io));
        file.set_size(2_u64).unwrap();
        fs.fill(false);
        file.write_all_at(b"more", 4).unwrap();
        assert_eq!(file.size().unwrap(), 8_u64);
    }

    /// Verifies: [DESIGN] RULES.md D3642. A capped disk, filled, refuses a
    /// write of a limit on resources, SQLSTATE 53100, not of I/O, and
    /// freed takes it again.
    #[test]
    fn a_capped_disk_refuses_as_a_storage_limit_does() {
        let fs = FullDisk::capped();
        fs.create_dir_all(Path::new("/d")).unwrap();
        let file = fs.open(Path::new("/d/f"), OpenMode::CreateNew).unwrap();
        fs.fill(true);
        let refused = file.write_all_at(b"four", 0).unwrap_err();
        assert_eq!((refused.code, refused.sqlstate()), (Code::Resources, SqlState::DISK_FULL));
        fs.fill(false);
        file.write_all_at(b"four", 0).unwrap();
    }
}
