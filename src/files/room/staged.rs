//! \[DESIGN\] The file system a replica's state transfer stages through
//! (RULES.md D3423). A transfer writes its staged files in the database's
//! `transfer/` outside the file manager, as it runs on the driver's turn
//! and outlives the database's service, which an install ends and begins
//! again. So it is given the file system the database's files are opened
//! from, wrapped. Each write that grows a file is admitted as a scratch
//! file's is (`room/scratch.rs`), and each length, removal and rename is
//! told to the count, so the staged bytes count against STORAGE.MAX_BYTES
//! as they are written, not only as the database next opens. A write
//! refused leaves the transfer to wait (`turborel-replication`'s
//! `transfer.rs`).
//!
//! A cluster log node's groups keep their journals and relays through the
//! same wrapping made only to count (`Staging::counting`, RULES.md D3425).
//! Their files are the node's own, so they count as written, but a member
//! must hold what its group commits, so the node admits a client's append
//! before the group takes it rather than refusing a member's write.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::super::Registry;
use crate::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use crate::error::Result;

/// \[DESIGN\] A file system whose files the database's count follows and
/// whose growth STORAGE.MAX_BYTES admits, as the module says.
pub struct Staging {
    inner: Arc<dyn FileSystem>,
    registry: Arc<Registry>,
    /// Whether a write that grows a file is admitted, or only counted.
    admits: bool,
}

impl Staging {
    /// `inner`, its files counted in `registry`'s count.
    pub fn over(inner: Arc<dyn FileSystem>, registry: Arc<Registry>) -> Staging {
        Staging { inner, registry, admits: true }
    }

    /// `inner`, its files counted in `registry`'s count and never refused.
    pub fn counting(inner: Arc<dyn FileSystem>, registry: Arc<Registry>) -> Staging {
        Staging { inner, registry, admits: false }
    }
}

impl FileSystem for Staging {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let file = self.inner.open(path, mode)?;
        if mode == OpenMode::CreateNew {
            self.registry.meter.outside(path, 0);
        }
        Ok(Box::new(Staged { file, path: path.to_path_buf(), registry: Arc::clone(&self.registry), admits: self.admits }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)?;
        self.registry.meter.removed(path);
        Ok(())
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to)?;
        self.registry.meter.renamed(from, to);
        Ok(())
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.inner.remove_tree(path)?;
        self.registry.meter.removed(path);
        Ok(())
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
    fn versions(&self) -> Option<&dyn crate::disk::store::Versions> {
        self.inner.versions()
    }
    fn resize_cache(&self, bytes: Option<usize>) -> Result<bool> {
        self.inner.resize_cache(bytes)
    }
}

/// A file opened through `Staging`.
struct Staged {
    file: Box<dyn DiskFile>,
    path: PathBuf,
    registry: Arc<Registry>,
    admits: bool,
}

impl Staged {
    /// Admits growing the file to `end` bytes, if that grows it past the
    /// length counted.
    fn admit(&self, end: u64) -> Result<u64> {
        let known = self.registry.meter.length_of(&self.path);
        if self.admits && end > known && self.registry.capped() {
            self.registry.admit_scratch(&self.path, end.saturating_sub(known))?;
        }
        Ok(known)
    }
}

impl DiskFile for Staged {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.file.read_at(buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        let end = offset.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        let known = self.admit(end)?;
        let written = self.file.write_all_at(data, offset);
        // One that failed may have written part, so its length is asked.
        let now = if written.is_ok() { end.max(known) } else { self.file.size().unwrap_or(known) };
        self.registry.meter.outside(&self.path, now);
        written
    }
    fn size(&self) -> Result<u64> {
        self.file.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.admit(size)?;
        self.file.set_size(size)?;
        self.registry.meter.outside(&self.path, size);
        Ok(())
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.file.sync(durability)
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.file.reserve(size)
    }
}
