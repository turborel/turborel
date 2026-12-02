//! \[TOOL\] A file system over another whose syncs a test holds, as a slow
//! or loaded disk holds them (RULES.md D1635). While held, a sync of any of
//! its files waits, counted, until it is let go. Everything else passes
//! through. The replication tests and the server's share it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::error::Result;

/// Whether syncs are held, and how many waited, with what lets them go.
#[derive(Default)]
struct Gate {
    state: Mutex<(bool, u64)>,
    let_go: Condvar,
}

impl Gate {
    /// Its state, locked. A lock poisoned by a test's panic still holds a
    /// whole state, as each change of it is one store.
    fn locked(&self) -> MutexGuard<'_, (bool, u64)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// \[TOOL\] A file system whose syncs a test holds, as the module's
/// documentation says.
pub struct HeldSyncs {
    inner: Arc<dyn FileSystem>,
    gate: Arc<Gate>,
}

/// A file of a `HeldSyncs`.
struct HeldFile {
    inner: Box<dyn DiskFile>,
    gate: Arc<Gate>,
}

impl HeldSyncs {
    /// `inner`, its syncs not held.
    pub fn over(inner: Arc<dyn FileSystem>) -> HeldSyncs {
        HeldSyncs { inner, gate: Arc::default() }
    }

    /// Holds the syncs from now on, or lets every one go, as `held` says.
    pub fn hold(&self, held: bool) {
        self.gate.locked().0 = held;
        self.gate.let_go.notify_all();
    }

    /// How many syncs waited, held.
    pub fn waited(&self) -> u64 {
        self.gate.locked().1
    }

    /// Waits until `syncs` syncs waited, held, and tells whether they did
    /// within `most`. The bound only turns a hang into a failure (R-TEST-5).
    pub fn until_waited(&self, syncs: u64, most: std::time::Duration) -> bool {
        let (state, _) =
            self.gate.let_go.wait_timeout_while(self.gate.locked(), most, |s| s.1 < syncs).unwrap_or_else(PoisonError::into_inner);
        state.1 >= syncs
    }
}

impl FileSystem for HeldSyncs {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let inner = self.inner.open(path, mode)?;
        Ok(Box::new(HeldFile { inner, gate: Arc::clone(&self.gate) }))
    }

    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to)
    }

    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.inner.remove_tree(path)
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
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
}

impl DiskFile for HeldFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.inner.read_at(buf, offset)
    }

    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.inner.write_all_at(data, offset)
    }

    fn size(&self) -> Result<u64> {
        self.inner.size()
    }

    fn set_size(&self, size: u64) -> Result<()> {
        self.inner.set_size(size)
    }

    /// It waits while syncs are held, counted once, then syncs.
    fn sync(&self, durability: Durability) -> Result<()> {
        let mut state = self.gate.locked();
        if state.0 {
            state.1 = state.1.saturating_add(1);
            self.gate.let_go.notify_all();
            while state.0 {
                state = self.gate.let_go.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        }
        drop(state);
        self.inner.sync(durability)
    }

    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use turborel::disk::memory::MemoryFileSystem;

    use super::*;

    /// Verifies: [TOOL] R-TEST-10, RULES.md D1635. A sync of a file waits
    /// while syncs are held, counted, and goes on once they are let go. A
    /// write does not wait.
    #[test]
    fn a_held_sync_waits_until_let_go() {
        let fs = Arc::new(HeldSyncs::over(Arc::new(MemoryFileSystem::new())));
        let file = fs.open(Path::new("/f"), OpenMode::CreateNew).unwrap();
        file.sync(Durability::Full).unwrap();
        fs.hold(true);
        file.write_all_at(b"four", 0).unwrap();
        let syncing = thread::spawn(move || file.sync(Durability::Full));
        assert!(fs.until_waited(1, Duration::from_secs(10)), "the sync waited");
        assert!(!syncing.is_finished(), "held");
        fs.hold(false);
        syncing.join().unwrap().unwrap();
        assert_eq!(fs.waited(), 1_u64);
    }
}
