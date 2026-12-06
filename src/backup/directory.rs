//! \[EXTENSION\] The built-in backup target (RULES.md D166). It keeps
//! objects as files under a directory, an object's `/`-separated parts its
//! directories and file. An upload is written to a file of its own beside
//! where the object goes, named with `UPLOAD_MARK`. As it finishes, the
//! file is synced and linked into place, and its directory synced. The
//! link fails if the object exists, so an object is never replaced, even
//! by two uploads of one name finishing at once. So an object is there
//! whole or not at all, whatever crash comes. Uploads a crash left behind
//! are never listed. The directories of a space whose objects are all
//! removed, as a range a page node drops, are removed by
//! `remove_emptied` (RULES.md D4090).

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::after_scheme;
use super::target::{BackupTarget, DIR_SCHEME, SEPARATOR, TargetProvider, UPLOAD_MARK, check_name, exists, no_object, no_upload};
use crate::disk::io::{DiskFile, Durability, FileSystem, OpenMode, OsFileSystem};
use crate::error::{Code, Result, SqlError};
use crate::sync::lock;

/// An upload under way. It holds its object's name, its file and where it
/// is, and how much was written.
struct Upload {
    name: String,
    path: PathBuf,
    file: Box<dyn DiskFile>,
    written: u64,
}

/// \[EXTENSION\] A target of files under a directory, as the module's
/// documentation says.
pub struct DirectoryTarget {
    location: String,
    root: PathBuf,
    uploads: Mutex<HashMap<u64, Upload>>,
    next: AtomicU64,
}

impl DirectoryTarget {
    /// The target under `root`, made if missing, named `location`.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the directory cannot be made.
    pub fn new(location: &str, root: &Path) -> Result<DirectoryTarget> {
        OsFileSystem.create_dir_all(root)?;
        Ok(DirectoryTarget {
            location: location.to_owned(),
            root: root.to_path_buf(),
            uploads: Mutex::new(HashMap::new()),
            next: AtomicU64::new(0),
        })
    }

    /// Where the directory of the parts `within` is.
    fn path_within(&self, within: &str) -> PathBuf {
        if within.is_empty() { self.root.clone() } else { self.path(within) }
    }

    /// Where object `name` is.
    fn path(&self, name: &str) -> PathBuf {
        name.split(SEPARATOR).fold(self.root.clone(), |path, part| path.join(part))
    }

    /// The names of the files under `dir`, as objects, `within` before
    /// them, into `into`.
    fn walk(dir: &Path, within: &str, into: &mut Vec<String>) -> Result<()> {
        for path in OsFileSystem.read_dir(dir)? {
            let Some(part) = path.file_name().and_then(|n| n.to_str()) else { continue };
            let name = if within.is_empty() { part.to_owned() } else { format!("{within}{SEPARATOR}{part}") };
            if path.is_dir() {
                Self::walk(&path, &name, into)?;
            } else if !part.contains(UPLOAD_MARK) {
                into.push(name);
            }
        }
        Ok(())
    }

    /// Removes `dir` if it holds no file at any depth, each directory under
    /// it the deepest first, and syncs the directory each was in, so the
    /// removal lasts as an object's making does. Whether `dir` was removed.
    fn remove_if_empty(dir: &Path) -> Result<bool> {
        let mut kept = false;
        for path in OsFileSystem.read_dir(dir)? {
            if !(path.is_dir() && Self::remove_if_empty(&path)?) {
                kept = true;
            }
        }
        if kept {
            return Ok(false);
        }
        std::fs::remove_dir(dir).map_err(|e| unremoved(dir, &e))?;
        dir.parent().map_or(Ok(()), |parent| OsFileSystem.sync_dir(parent))?;
        Ok(true)
    }
}

/// The failure to remove the directory `dir`, emptied.
fn unremoved(dir: &Path, e: &std::io::Error) -> SqlError {
    SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D4090: the directory {} could not be removed: {e}", dir.display()))
}

/// The failure to link `from` to `to`.
fn linking(from: &Path, to: &Path, e: &std::io::Error) -> SqlError {
    SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D166: {} could not be linked to {}: {e}", from.display(), to.display()))
}

impl BackupTarget for DirectoryTarget {
    fn location(&self) -> String {
        self.location.clone()
    }

    fn begin(&self, name: &str) -> Result<u64> {
        check_name(name)?;
        let target = self.path(name);
        if let Some(parent) = target.parent() {
            OsFileSystem.create_dir_all(parent)?;
        }
        // Another target over the directory in this process numbers its
        // uploads from 0 too, so an upload's file there already is
        // another's, and the next number is tried. Making the file is the
        // claim on its name, and the numbers only rise, so the tries end
        // (RULES.md D1592).
        loop {
            let upload = self.next.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!("{}{UPLOAD_MARK}{}-{upload}", target.display(), std::process::id()));
            match OsFileSystem.open(&path, OpenMode::CreateNew) {
                Ok(file) => {
                    lock(&self.uploads)?.insert(upload, Upload { name: name.to_owned(), path, file, written: 0 });
                    return Ok(upload);
                }
                Err(e) => {
                    if !OsFileSystem.exists(&path)? {
                        return Err(e);
                    }
                }
            }
        }
    }

    fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
        let mut uploads = lock(&self.uploads)?;
        let held = uploads.get_mut(&upload).ok_or_else(|| no_upload(upload))?;
        held.file.write_all_at(bytes, held.written)?;
        held.written = held.written.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        Ok(())
    }

    fn finish(&self, upload: u64) -> Result<()> {
        let held = lock(&self.uploads)?.remove(&upload).ok_or_else(|| no_upload(upload))?;
        let target = self.path(&held.name);
        let refused = |e: SqlError| {
            OsFileSystem.discard(&held.path);
            Err(e)
        };
        if let Err(e) = held.file.sync(Durability::Full) {
            return refused(e);
        }
        // A hard link, unlike a rename, never replaces what is at its
        // target. So the check that the object is not there and its making
        // are one step, and no other upload can come between them.
        if let Err(e) = std::fs::hard_link(&held.path, &target) {
            let refusal = if e.kind() == ErrorKind::AlreadyExists { exists(&held.name) } else { linking(&held.path, &target, &e) };
            return refused(refusal);
        }
        // The object is made. An upload's name left by a failed removal is
        // never listed, so the failure cannot matter (R-ERR-3).
        OsFileSystem.discard(&held.path);
        target.parent().map_or(Ok(()), |dir| OsFileSystem.sync_dir(dir))
    }

    fn abandon(&self, upload: u64) -> Result<()> {
        let held = lock(&self.uploads)?.remove(&upload);
        held.map_or(Ok(()), |h| OsFileSystem.remove(&h.path))
    }

    fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
        check_name(name)?;
        let path = self.path(name);
        if !OsFileSystem.exists(&path)? {
            return Err(no_object(name));
        }
        let file = OsFileSystem.open(&path, OpenMode::ReadOnly)?;
        let size = file.size()?;
        let left = size.saturating_sub(offset).min(u64::from(max));
        let mut out = vec![0; usize::try_from(left).unwrap_or(0)];
        let mut filled = 0;
        while filled < out.len() {
            let at = offset.saturating_add(u64::try_from(filled).unwrap_or(u64::MAX));
            let read = file.read_at(out.get_mut(filled..).unwrap_or_default(), at)?;
            if read == 0 {
                break;
            }
            filled = filled.saturating_add(read);
        }
        out.truncate(filled);
        Ok(out)
    }

    /// Walks only the directory the prefix's parts before its last `/`
    /// name, as every object of the prefix is under it. So a store of many
    /// databases lists one's objects alone (RULES.md D1531).
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let mut names = Vec::new();
        let within = prefix.rsplit_once(SEPARATOR).map_or("", |(dir, _)| dir);
        let parts_ok = within.is_empty() || check_name(within).is_ok();
        let dir = if parts_ok { self.path_within(within) } else { self.root.clone() };
        if parts_ok && !within.is_empty() && !OsFileSystem.exists(&dir)? {
            return Ok(names);
        }
        Self::walk(&dir, if parts_ok { within } else { "" }, &mut names)?;
        names.retain(|n| n.starts_with(prefix));
        names.sort();
        Ok(names)
    }

    fn remove(&self, name: &str) -> Result<()> {
        check_name(name)?;
        let path = self.path(name);
        if OsFileSystem.exists(&path)? { OsFileSystem.remove(&path) } else { Ok(()) }
    }

    fn size(&self, name: &str) -> Result<u64> {
        check_name(name)?;
        let path = self.path(name);
        if !OsFileSystem.exists(&path)? {
            return Err(no_object(name));
        }
        OsFileSystem.open(&path, OpenMode::ReadOnly)?.size()
    }

    /// Removes the directories under the parts `within` that hold no
    /// object, `within`'s own among them, the deepest first. A directory
    /// still holding a file, an upload a crash left among them, is kept.
    fn remove_emptied(&self, within: &str) -> Result<()> {
        check_name(within)?;
        let dir = self.path(within);
        if OsFileSystem.exists(&dir)? {
            Self::remove_if_empty(&dir)?;
        }
        Ok(())
    }
}

/// \[EXTENSION\] The provider of directory targets, of the scheme `dir`
/// and of locations with none. The directory is the location's path after
/// its scheme.
pub struct DirectoryProvider;

impl TargetProvider for DirectoryProvider {
    fn scheme(&self) -> &str {
        DIR_SCHEME
    }

    fn open(&self, location: &str) -> Result<Arc<dyn BackupTarget>> {
        Ok(Arc::new(DirectoryTarget::new(location, Path::new(after_scheme(location)))?))
    }
}
