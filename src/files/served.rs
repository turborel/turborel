//! \[DESIGN\] The files of one service of a database (RULES.md D3824). A
//! database's file manager and its registry are shared by every service a
//! database opened again in place begins (RULES.md D3820). A record
//! appended outside the checkpoints' turn, of a sequence, a restore point
//! or the statement log, may find its segment full and begin the next just
//! as the database's changes stop, or once its service has ended and the
//! next writes the log. A segment so made would stand in the next
//! service's log, or be one it makes again. So each service opens its
//! files through a view of its own (`ServedFiles`), which makes none of the
//! database's own files once the service has ended or its changes stopped
//! (`ServiceEnd`). The log then goes on in the segment it has, as when a
//! segment cannot be begun, and that segment's handle is fenced as the
//! service ends (RULES.md D3821). Spill files, transfers and the files of
//! plug-ins are made as ever, as queries go on. A group's journal is kept
//! beneath the views, as its driver alone writes it and it outlasts every
//! service (`StorePlace::lasting`, RULES.md D4313).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::FileKind;
use crate::disk::io::{DiskFile, FileLock, FileSystem, OpenMode};
use crate::error::{Code, Result, SqlError};

/// Whether `kind` is of the database's own files, which a service ended in
/// place gives up and the service after opens again and writes.
pub(crate) fn the_databases(kind: FileKind) -> bool {
    match kind {
        FileKind::Data | FileKind::Shadow | FileKind::Catalog | FileKind::Log | FileKind::Undo | FileKind::Groups | FileKind::Opened => {
            true
        }
        // A replica's mark of a directory to make again is its driver's,
        // made as the service is given up (RULES.md D3620).
        FileKind::Remade | FileKind::Spill | FileKind::Transfer | FileKind::Plugin | FileKind::Server | FileKind::Other => false,
    }
}

/// \[DESIGN\] Whether a service of a database has ended, or its changes
/// stopped, as the module says.
#[derive(Default)]
pub(crate) struct ServiceEnd {
    ended: AtomicBool,
}

impl ServiceEnd {
    /// Ends it. It is never begun again; the next service has its own.
    pub(crate) fn end(&self) {
        self.ended.store(true, Ordering::Release);
    }

    /// Whether it has ended.
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }
}

/// \[DESIGN\] The files of one service, as the module says: its database's
/// file manager, `inner`, which makes none of the database's own files once
/// `end` has ended.
pub(crate) struct ServedFiles {
    inner: Arc<dyn FileSystem>,
    end: Arc<ServiceEnd>,
}

impl ServedFiles {
    /// The files of the service whose end is `end`, through `inner`.
    pub(crate) fn new(inner: Arc<dyn FileSystem>, end: Arc<ServiceEnd>) -> ServedFiles {
        ServedFiles { inner, end }
    }
}

impl FileSystem for ServedFiles {
    /// A file of the database's own made new is refused once the service
    /// ended, as an I/O error naming the decision.
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if mode == OpenMode::CreateNew && self.end.ended() && the_databases(FileKind::of(path)) {
            let why = "its service ended, or its changes stopped, until the database is opened again";
            return Err(SqlError::new(Code::Io, format!("[DESIGN] RULES.md D3824: {} is not made: {why}", path.display())));
        }
        self.inner.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)
    }
    fn discard(&self, path: &Path) {
        self.inner.discard(path);
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    fn create_dir_durably(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_durably(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.inner.remove_tree(path)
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

// Unit tests of a service's files (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
