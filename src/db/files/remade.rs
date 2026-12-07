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
//! holding no record, so its replica fetches the group's state. It stays
//! while a database opened there to follow holds no record of its group's
//! log, so a restart before the state arrives finds the database made
//! anew still (RULES.md D4201), and is taken out as an opening ends
//! otherwise, or as a replay gives it a record. It holds
//! the id of the database whose files were given up, when that is known,
//! and the database made anew takes that id, so the segments of the log
//! it keeps, which name it, are still its own (RULES.md D1641).

use std::path::Path;

use crate::disk::block::DATABASE_ID_BYTES;
use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::error::Result;
use crate::files::REMADE;

/// Marks `dir` of `fs` as made again, durably, unless it is so already,
/// naming the database `id` whose files are given up, if it is known.
///
/// # Errors
///
/// The file system's.
pub(in crate::db) fn mark(fs: &dyn FileSystem, dir: &Path, id: Option<&[u8; DATABASE_ID_BYTES]>) -> Result<()> {
    let path = dir.join(REMADE);
    if !fs.exists(&path)? {
        let file = fs.open(&path, OpenMode::CreateNew)?;
        if let Some(id) = id {
            file.write_all_at(id, 0)?;
        }
        file.sync(Durability::Full)?;
        fs.sync_dir(dir)?;
    }
    Ok(())
}

/// The id the mark of `dir` of `fs` names, if it is there and names one.
///
/// # Errors
///
/// The file system's.
pub(in crate::db) fn named(fs: &dyn FileSystem, dir: &Path) -> Result<Option<[u8; DATABASE_ID_BYTES]>> {
    let path = dir.join(REMADE);
    if !fs.exists(&path)? {
        return Ok(None);
    }
    let mut id = [0_u8; DATABASE_ID_BYTES];
    let read = fs.open(&path, OpenMode::ReadOnly)?.read_at(&mut id, 0)?;
    Ok((read == DATABASE_ID_BYTES).then_some(id))
}

/// Whether `dir` of `fs` is marked as made again.
///
/// # Errors
///
/// The file system's.
pub(in crate::db) fn marked(fs: &dyn FileSystem, dir: &Path) -> Result<bool> {
    fs.exists(&dir.join(REMADE))
}

/// Takes the mark out of `dir` of `fs`, durably, once a catalog that
/// holds a record of its group's log, or a database's own, is there.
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
