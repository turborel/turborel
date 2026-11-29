//! \[DESIGN\] The walk of a directory tree through a `FileSystem`
//! (RULES.md D56). The trait has no way to ask what an entry is, so an
//! entry that reads as a directory is one, and an entry that opens as a
//! file is one. An entry that is neither is an error, never taken for a
//! file.

use std::path::{Path, PathBuf};

use super::{FileSystem, OpenMode};
use crate::error::Result;

/// Every file under `dir` of `fs`, by path, sorted. An entry that reads as
/// a directory is walked in turn.
///
/// # Errors
///
/// SQLCODE -915 if `dir` cannot be read, or an entry neither reads as a
/// directory nor opens as a file. The error is the directory's.
pub(crate) fn walk(fs: &dyn FileSystem, dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(at) = pending.pop() {
        for entry in fs.read_dir(&at)? {
            match fs.read_dir(&entry) {
                Ok(_) => pending.push(entry),
                Err(unread) => {
                    if fs.open(&entry, OpenMode::ReadOnly).is_err() {
                        return Err(unread);
                    }
                    found.push(entry);
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests;
