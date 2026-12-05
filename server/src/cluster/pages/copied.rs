//! \[EXTENSION\] A database's directory copied into a store (RULES.md
//! D3600). A restore writes its files before it opens the database, and
//! a store takes a file only in a space a database holds open, so a seed
//! restores into a file system of its own and copies the database closed
//! from there. The copy holds the space as a database does, puts every
//! file, and commits the space once, so a copy cut short leaves no
//! manifest and so no database in the store.

use std::path::Path;

use turborel::disk::io::{DiskFile, Durability, FileSystem, OpenMode};
use turborel::error::Result;

/// \[DESIGN\] The bytes copied at once.
const CHUNK: usize = 1 << 20;
/// The file a database locks while it is open, which the copy takes in
/// its place and does not copy.
const LOCK: &str = "lock";

/// Copies the database closed at `from_dir` of `from` to `to_dir` of
/// `store`, as the module says.
///
/// # Errors
///
/// As either file system fails, or `to_dir` is held by a database.
pub(super) fn copy_into((from, from_dir): (&dyn FileSystem, &Path), (store, to_dir): (&dyn FileSystem, &Path)) -> Result<()> {
    store.create_dir_all(to_dir)?;
    let _held = store.lock(&to_dir.join(LOCK))?;
    copy_tree((from, from_dir), (store, to_dir))?;
    store.sync_dir(to_dir)
}

/// Copies every entry of `dir` of `from` to `to` of `store`, a directory
/// by its entries.
fn copy_tree((from, dir): (&dyn FileSystem, &Path), (store, to): (&dyn FileSystem, &Path)) -> Result<()> {
    for entry in from.read_dir(dir)? {
        let Some(name) = entry.file_name() else { continue };
        if name == LOCK {
            continue;
        }
        let target = to.join(name);
        // A path that is a directory lists its entries; a file does not.
        match from.read_dir(&entry) {
            Ok(_) => {
                store.create_dir_all(&target)?;
                copy_tree((from, &entry), (store, &target))?;
            }
            Err(_) => copy_file(&*from.open(&entry, OpenMode::ReadOnly)?, store, &target)?,
        }
    }
    Ok(())
}

/// Copies `file` to `target` of `store`, synced.
fn copy_file(file: &dyn DiskFile, store: &dyn FileSystem, target: &Path) -> Result<()> {
    let out = store.open(target, OpenMode::CreateNew)?;
    let (size, mut buf, mut at) = (file.size()?, vec![0_u8; CHUNK], 0_u64);
    while at < size {
        let read = file.read_at(&mut buf, at)?;
        let Some(bytes) = buf.get(..read).filter(|b| !b.is_empty()) else { break };
        out.write_all_at(bytes, at)?;
        at = at.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
    }
    out.sync(Durability::Data)
}
