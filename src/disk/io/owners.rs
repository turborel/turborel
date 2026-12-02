//! \[DESIGN\] What makes the files and directories of `OsFileSystem` its
//! user's alone, and syncs a directory, by platform (RULES.md D56).

use std::fs::{self, OpenOptions};
use std::path::Path;

use super::failed;
use crate::error::Result;

/// Options that make a file its user's alone, as 0600.
#[cfg(unix)]
pub(super) fn owners() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = OpenOptions::new();
    options.mode(0o600);
    options
}

/// On Windows a file takes what its directory gives.
#[cfg(windows)]
pub(super) fn owners() -> OpenOptions {
    OpenOptions::new()
}

/// A maker of directories, and of those they are in, each its user's
/// alone, as 0700. A directory that exists is left as it is.
#[cfg(unix)]
pub(super) fn owners_directories() -> fs::DirBuilder {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder
}

/// On Windows a directory takes what its parent gives.
#[cfg(windows)]
pub(super) fn owners_directories() -> fs::DirBuilder {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    builder
}

/// On Unix a directory is synced like a file.
#[cfg(unix)]
pub(super) fn sync_directory(path: &Path) -> Result<()> {
    let dir = fs::File::open(path).map_err(|e| super::not_opened(path, &e))?;
    dir.sync_all().map_err(|e| failed("sync the directory", path, &e))
}

/// On Windows std cannot open a directory to sync it; NTFS journals the
/// metadata of creating and removing files instead. The directory must exist.
#[cfg(windows)]
pub(super) fn sync_directory(path: &Path) -> Result<()> {
    fs::metadata(path).map(|_| ()).map_err(|e| failed("sync the directory", path, &e))
}
