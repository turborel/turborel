//! \[DESIGN\] A store's file system as a `FileSystem` (RULES.md D1530,
//! D1536). Each path goes to one of three places. The files a database
//! never syncs, its spill files and the log of older row versions, and
//! their directories, go to the local file system. A path within a
//! locked space goes to the space. Any other path is a directory outside
//! every space, kept in memory, or a space not open, found by its
//! manifests.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use super::file::StoredFile;
use super::space::{Space, failed};
use super::tree::CHUNK_BYTES;
use super::{Shared, StoreFileSystem, keys, list, moved, space_of};
use crate::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use crate::error::Result;
use crate::files::FileKind;
use crate::sync::lock;

/// \[DESIGN\] The names of the directories of a database's own directory
/// whose files are never synced, its spill areas' and its older row
/// versions' (`db/files.rs`).
pub const LOCAL_DIRS: [&str; 2] = ["tmp", "undo"];

/// Where a path goes.
enum Route {
    /// To the local file system.
    Local,
    /// To a space, at a path within it.
    Space(Arc<Space>, PathBuf),
    /// Outside every space.
    Outside,
}

/// The bytes of `chunks` chunks.
fn chunk_bytes(chunks: usize) -> usize {
    chunks.saturating_mul(CHUNK_BYTES)
}

impl StoreFileSystem {
    /// Where `path` goes.
    fn route(&self, path: &Path) -> Result<Route> {
        let never_synced = matches!(FileKind::of(path), FileKind::Undo | FileKind::Spill);
        let found = space_of(&self.shared, path)?;
        let local_dir = found.as_ref().is_some_and(|(_, rel)| LOCAL_DIRS.iter().any(|d| rel.as_os_str() == *d));
        if never_synced || local_dir {
            return Ok(Route::Local);
        }
        Ok(found.map_or(Route::Outside, |(space, rel)| Route::Space(space, rel)))
    }

    /// Whether a directory outside every space is at `path`, made here,
    /// above a space locked, or a space in the store.
    fn outside_exists(&self, path: &Path) -> Result<bool> {
        let made = lock(&self.shared.outside)?.contains(path);
        let above = lock(&self.shared.spaces)?.keys().any(|d| d.starts_with(path));
        if made || above {
            return Ok(true);
        }
        Ok(!list(&self.shared, &keys::manifests(&keys::space_name(path)))?.is_empty())
    }

    /// Lets go of the unsynced chunks of `files`, gone, and takes them off
    /// the cache's count under the same lock, so a handle still open on one
    /// never puts and cleans them again (RULES.md D2720).
    fn gone(&self, files: &[Arc<StoredFile>]) -> Result<()> {
        for file in files {
            let mut st = file.state()?;
            let held = std::mem::take(&mut st.dirty).len();
            self.shared.cache.cleaned(chunk_bytes(held));
        }
        Ok(())
    }

    /// The refusal of a file outside every space.
    fn no_space(what: &str, path: &Path) -> crate::error::SqlError {
        failed(what, path, "RULES.md D1530: it is in no database's directory the store holds open")
    }
}

impl FileSystem for StoreFileSystem {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        match self.route(path)? {
            Route::Local => self.shared.local.open(path, mode),
            Route::Space(space, rel) => {
                let file = space.open(&rel, mode)?;
                let shared = Arc::clone(&self.shared);
                Ok(Box::new(StoreFile { file, space, shared, writable: mode != OpenMode::ReadOnly, path: path.to_path_buf() }))
            }
            Route::Outside => Err(Self::no_space("open", path)),
        }
    }
    fn remove(&self, path: &Path) -> Result<()> {
        match self.route(path)? {
            Route::Local => self.shared.local.remove(path),
            Route::Space(space, rel) => self.gone(&[space.remove(&rel)?]),
            Route::Outside => Err(Self::no_space("remove", path)),
        }
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        match self.route(path)? {
            Route::Local => self.shared.local.exists(path),
            Route::Space(space, rel) => space.exists(&rel),
            Route::Outside => self.outside_exists(path),
        }
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        match self.route(path)? {
            Route::Local => self.shared.local.create_dir_all(path),
            Route::Space(space, rel) => space.create_dir_all(&rel),
            Route::Outside => {
                lock(&self.shared.outside)?.extend(path.ancestors().filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf));
                Ok(())
            }
        }
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        match self.route(path)? {
            Route::Local => self.shared.local.read_dir(path),
            Route::Space(space, rel) => space.read_dir(&rel),
            Route::Outside => {
                let mut entries: Vec<PathBuf> = lock(&self.shared.outside)?.iter().filter(|p| p.parent() == Some(path)).cloned().collect();
                entries.extend(lock(&self.shared.spaces)?.keys().filter(|p| p.parent() == Some(path)).cloned());
                entries.sort();
                entries.dedup();
                Ok(entries)
            }
        }
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        match self.route(path)? {
            Route::Local => self.shared.local.sync_dir(path),
            Route::Space(space, _) => {
                if space.journal_names()? {
                    return Ok(());
                }
                space.commit(&self.shared)
            }
            Route::Outside => Ok(()),
        }
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let refused = || failed("rename", from, "RULES.md D1536: it would move between the store and the local files, or between spaces");
        match (self.route(from)?, self.route(to)?) {
            (Route::Local, Route::Local) => self.shared.local.rename(from, to),
            (Route::Space(a, from_rel), Route::Space(b, to_rel)) => {
                if Arc::ptr_eq(&a, &b) {
                    a.rename(&from_rel, &to_rel)
                } else {
                    Err(refused())
                }
            }
            (Route::Outside, Route::Outside) => moved::rename_space(&self.shared, from, to),
            (Route::Local | Route::Space(..) | Route::Outside, Route::Local | Route::Space(..) | Route::Outside) => Err(refused()),
        }
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        match self.route(path)? {
            Route::Local => self.shared.local.remove_tree(path),
            Route::Space(space, rel) => {
                if rel.as_os_str().is_empty() {
                    return Err(failed("remove", path, "RULES.md D1530: its database has it open"));
                }
                self.gone(&space.remove_tree(&rel)?)
            }
            Route::Outside => {
                moved::remove_spaces(&self.shared, path)?;
                lock(&self.shared.outside)?.retain(|p| !p.starts_with(path));
                if self.shared.local.exists(path)? { self.shared.local.remove_tree(path) } else { Ok(()) }
            }
        }
    }
    /// \[DESIGN\] Claims the space of the lock's directory (RULES.md D1534).
    /// A store tells no opener whether an earlier one still runs, so the
    /// newest claimant always takes the space, and the lock tells each
    /// earlier one, here or in another process, that it is no longer held.
    /// Its next commit is then refused, so it never writes over the newer.
    fn lock(&self, path: &Path) -> Result<FileLock> {
        let dir = path.parent().unwrap_or(path);
        let space = Arc::new(Space::claim(&self.shared, dir)?);
        lock(&self.shared.spaces)?.insert(dir.to_path_buf(), Arc::clone(&space));
        let holding = space.holding();
        Ok(FileLock::taken_over(SpaceLock { shared: Arc::downgrade(&self.shared), space: Arc::downgrade(&space) }, holding))
    }
    fn versions(&self) -> Option<&dyn super::Versions> {
        Some(self)
    }
    fn resize_cache(&self, bytes: Option<usize>) -> Result<bool> {
        bytes.map_or(Ok(()), |b| self.resize(b)).map(|()| true)
    }
}

/// The lock of a space, which lets the space go as it is dropped.
struct SpaceLock {
    shared: Weak<Shared>,
    space: Weak<Space>,
}

impl Drop for SpaceLock {
    fn drop(&mut self) {
        let (Some(shared), Some(space)) = (self.shared.upgrade(), self.space.upgrade()) else { return };
        // A poisoned map is a panic elsewhere, which reports itself, and the
        // space then stays listed until the file system goes.
        if let Ok(mut spaces) = shared.spaces.lock()
            && spaces.get(&space.dir).is_some_and(|s| Arc::ptr_eq(s, &space))
        {
            spaces.remove(&space.dir);
        }
    }
}

/// \[DESIGN\] A file of a space, opened.
struct StoreFile {
    file: Arc<StoredFile>,
    space: Arc<Space>,
    shared: Arc<Shared>,
    writable: bool,
    path: PathBuf,
}

impl StoreFile {
    /// Refuses a change to a file opened to read.
    fn writable(&self) -> Result<()> {
        if self.writable { Ok(()) } else { Err(failed("write", &self.path, "it is open for reading only")) }
    }

    /// Once a write is `past` the cache's bound, the file's unsynced chunks
    /// are put at once, unless a sync of it is putting them already. The
    /// write counted the chunks it made unsynced as it made them, and what
    /// is let go is taken off the count where it is let go (RULES.md
    /// D2720).
    fn held(&self, past: bool) -> Result<()> {
        if !past {
            return Ok(());
        }
        let Ok(_turn) = self.file.syncing.try_lock() else { return Ok(()) };
        self.file.put_dirty(&self.shared, &self.space).map(|_| ())
    }
}

impl DiskFile for StoreFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.file.read_at(&self.shared, buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.writable()?;
        let past = self.file.write_at(&self.shared, data, offset)?;
        self.held(past)
    }
    fn size(&self) -> Result<u64> {
        Ok(self.file.state()?.size)
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.writable()?;
        let past = self.file.set_size(&self.shared, size)?;
        self.held(past)
    }
    /// \[DESIGN\] Puts what was written and then the space's manifest,
    /// for `Data` and `Full` alike, as the store's put is durable once it
    /// returns (RULES.md D1531, D1533). While a journal acknowledges the
    /// space's commits, it appends to the journal and syncs that instead
    /// (RULES.md D3592). `None` puts nothing.
    fn sync(&self, durability: Durability) -> Result<()> {
        match durability {
            Durability::None => Ok(()),
            Durability::Data | Durability::Full => {
                if self.space.journal_sync(&self.shared, &self.file)? {
                    return Ok(());
                }
                self.file.sync(&self.shared, &self.space).map(|_| ())
            }
        }
    }
}

/// \[DESIGN\] `file` of `space`, as a file opened to read only, at `path`
/// for messages (RULES.md D1538).
pub(crate) fn read_only(file: Arc<StoredFile>, space: Arc<Space>, shared: Arc<Shared>, path: &Path) -> Box<dyn DiskFile> {
    Box::new(StoreFile { file, space, shared, writable: false, path: path.to_path_buf() })
}
