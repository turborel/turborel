//! Unit tests of the walk of a directory tree (RULES.md R-TEST-1, R-TEST-2).

use super::*;
use crate::disk::io::{DiskFile, FileLock};
use crate::disk::memory::MemoryFileSystem;
use crate::error::{Code, SqlError};

/// A file system in memory whose directory `unreadable` cannot be read.
struct Unreadable {
    inner: MemoryFileSystem,
    unreadable: PathBuf,
}

impl FileSystem for Unreadable {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        self.inner.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.inner.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        if path == self.unreadable {
            return Err(SqlError::new(Code::Io, "[DESIGN] permission denied"));
        }
        self.inner.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.inner.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.inner.lock(path)
    }
}

/// Verifies: [DESIGN] RULES.md D56, `walk`. It finds every file under a
/// directory, sorted, through the directories below it. A directory that
/// cannot be read fails the walk with its error, SQLCODE -915.
///
/// Regression test (R-TEST-7): a directory that could not be read was
/// taken for a file, and the files in it were silently missed.
#[test]
fn a_directory_not_read_is_an_error_not_a_file() {
    let fs = Unreadable { inner: MemoryFileSystem::new(), unreadable: PathBuf::from("/d/locked") };
    fs.create_dir_all(Path::new("/d/sub")).unwrap();
    fs.create_dir_all(Path::new("/d/locked")).unwrap();
    for file in ["/d/b", "/d/sub/a", "/d/locked/c"] {
        drop(fs.open(Path::new(file), OpenMode::CreateNew).unwrap());
    }
    let refused = walk(&fs, Path::new("/d")).err().map(|e| e.code);
    assert_eq!(refused, Some(Code::Io));
    let readable = Unreadable { inner: fs.inner, unreadable: PathBuf::from("/none") };
    assert_eq!(walk(&readable, Path::new("/d")).unwrap(), ["/d/b", "/d/locked/c", "/d/sub/a"].map(PathBuf::from));
}
