//! \[TOOL\] A file system in memory whose disk fills up and is freed again
//! as a test says (RULES.md D25, D57, D1429). While full, what would take
//! space fails as a full disk refuses it, of I/O (SQLCODE -915). That is a
//! file made, a directory made, a write past a file's end, and a file
//! grown. A write over bytes a file holds, a read, a sync and a removal
//! still succeed, as they take no space.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};

/// \[TOOL\] A file system in memory that a test fills and frees: see the
/// module's documentation.
#[derive(Default)]
pub struct FullDisk {
    inner: MemoryFileSystem,
    full: Arc<AtomicBool>,
}

/// A file of a `FullDisk`.
struct FullFile {
    inner: Box<dyn DiskFile>,
    full: Arc<AtomicBool>,
}

impl FullDisk {
    /// An empty disk with room.
    pub fn new() -> FullDisk {
        FullDisk::default()
    }

    /// Fills the disk, or frees it, as `full` says.
    pub fn fill(&self, full: bool) {
        self.full.store(full, Ordering::SeqCst);
    }

    /// Refuses what takes space while the disk is full.
    fn room(&self) -> Result<()> {
        room(&self.full)
    }
}

/// Refuses what takes space while `full` holds, as a full disk does.
fn room(full: &AtomicBool) -> Result<()> {
    if full.load(Ordering::SeqCst) {
        return Err(SqlError::new(Code::Io, "[TOOL] injected: no space left on device"));
    }
    Ok(())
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
        self.grows_to(offset.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX)))?;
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

    /// Verifies: [TOOL] RULES.md D25. Full, the disk refuses a file made and
    /// a write past a file's end, of I/O, and takes a write over what a
    /// file holds. Freed, it takes them again.
    #[test]
    fn a_full_disk_refuses_what_takes_space() {
        let fs = FullDisk::new();
        fs.create_dir_all(Path::new("/d")).unwrap();
        let file = fs.open(Path::new("/d/f"), OpenMode::CreateNew).unwrap();
        file.write_all_at(b"four", 0).unwrap();
        fs.fill(true);
        assert_eq!(fs.open(Path::new("/d/g"), OpenMode::CreateNew).err().map(|e| e.code), Some(Code::Io));
        assert_eq!(file.write_all_at(b"more", 4).err().map(|e| e.code), Some(Code::Io));
        file.write_all_at(b"FOUR", 0).unwrap();
        fs.fill(false);
        file.write_all_at(b"more", 4).unwrap();
        assert_eq!(file.size().unwrap(), 8_u64);
    }
}
