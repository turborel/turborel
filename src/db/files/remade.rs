//! \[EXTENSION\] The mark of a replica's directory whose state files were
//! given up (RULES.md D3620).
//!
//! A database opened in place, as a replica's is deposed, started again
//! or installs a state transfer, must never be made anew over its log.
//! Its log is the group's journal, which may have let go records only its
//! files held, and an empty database there would serve, or hand out, a
//! state that lost them. So an opening that finds no catalog beside a
//! log is refused, unless this mark is there. It is written, durably,
//! before the state files are removed (`clear_state_files`), by an
//! install and by a start whose journal no longer holds what its files
//! need. A crash or a failure before a catalog is written there again
//! leaves it, and the next opening makes the database anew from nothing,
//! holding no record, so its replica fetches the group's state. It is
//! taken out once an opening finds a catalog, or has made one.

use std::path::Path;

use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::error::Result;
use crate::files::REMADE;

/// Marks `dir` of `fs` as made again, durably, unless it is so already.
///
/// # Errors
///
/// The file system's.
pub(in crate::db) fn mark(fs: &dyn FileSystem, dir: &Path) -> Result<()> {
    let path = dir.join(REMADE);
    if !fs.exists(&path)? {
        fs.open(&path, OpenMode::CreateNew)?.sync(Durability::Full)?;
        fs.sync_dir(dir)?;
    }
    Ok(())
}

/// Whether `dir` of `fs` is marked as made again.
///
/// # Errors
///
/// The file system's.
pub(in crate::db) fn marked(fs: &dyn FileSystem, dir: &Path) -> Result<bool> {
    fs.exists(&dir.join(REMADE))
}

/// Takes the mark out of `dir` of `fs`, durably, once a catalog is there.
///
/// # Errors
///
/// The file system's.
pub(in crate::db) fn unmark(fs: &dyn FileSystem, dir: &Path) -> Result<()> {
    let path = dir.join(REMADE);
    if fs.exists(&path)? {
        fs.remove(&path)?;
        fs.sync_dir(dir)?;
    }
    Ok(())
}
