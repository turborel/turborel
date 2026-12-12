//! \[TOOL\] A file system in memory whose failed sync forgets what it was
//! to make durable, as a page cache may (RULES.md D25, D4320, R-TEST-5).
//! Rebello and others found that after a failed fsync some file systems
//! mark the pages it was writing clean while the cache still holds them
//! ("Can Applications Recover from fsync Failures?", USENIX ATC 2020). A
//! read then returns the bytes, a later sync succeeds without writing
//! them, and a power loss loses them though every sync after reported
//! success. The cache outlives the process, so a program started again
//! reads them too.
//!
//! Live, it is a `MemoryFileSystem` the process sees whole, which is the
//! cache. Each file's written bytes are dirty by pages of `PAGE` bytes. A
//! sync that succeeds makes its dirty pages durable and its size durable. A
//! sync told to fail (`fail_sync`) makes them clean and not durable, and
//! they are lost, read live but written by no later sync. A page written
//! again is dirty again whole, as a cache writes a page back whole. A crash
//! makes the live system the durable one again. A lost page then reads as
//! zeros (`Crash::Zeros`) or as the bytes it held when last made durable
//! (`Crash::Older`). Files and directories made, removed and renamed are
//! durable at once, so only what a sync of a file's bytes makes durable is
//! tested.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};

/// \[TOOL\] The unit a page cache marks dirty and writes back, the 4 KiB
/// page of the systems the study above tried.
pub const PAGE: u64 = 4096;

/// What a lost page reads as after a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crash {
    /// Zeros, as a page a file grew by and never wrote reads.
    Zeros,
    /// The bytes it held when it was last made durable, as a page written
    /// over in place keeps on the disk.
    Older,
}

/// One file's pages as the cache and the disk hold them.
#[derive(Default)]
struct Pages {
    /// The bytes the disk holds, to the size last made durable.
    durable: Vec<u8>,
    /// Pages written since they were last synced.
    dirty: BTreeSet<u64>,
    /// Pages a failed sync made clean, not durable, and not written since.
    lost: BTreeSet<u64>,
}

/// The pages of every file, and the sync to fail.
#[derive(Default)]
struct State {
    files: BTreeMap<PathBuf, Pages>,
    dirs: BTreeSet<PathBuf>,
    /// The paths of the syncs of files' bytes, in order.
    synced: Vec<PathBuf>,
    /// The sync to fail, of a file whose path holds the text, after as
    /// many more of such files as the number says.
    fail: Option<(String, usize)>,
    /// The paths of the syncs that failed, in order.
    failed: Vec<PathBuf>,
}

/// `mutex`, locked. A poisoned lock is a fixture's panic, so it fails the
/// test (RULES.md R-TEST-4).
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

/// The pages bytes `from` to `to` touch.
fn pages(from: u64, to: u64) -> std::ops::Range<u64> {
    if to <= from {
        return 0..0;
    }
    from.checked_div(PAGE).unwrap_or(0)..to.div_ceil(PAGE)
}

/// \[TOOL\] A file system in memory whose failed sync forgets, as the
/// module's documentation says.
#[derive(Default)]
pub struct ForgetfulFileSystem {
    live: Mutex<Arc<MemoryFileSystem>>,
    state: Arc<Mutex<State>>,
}

/// A file of a `ForgetfulFileSystem`.
struct ForgetfulFile {
    inner: Box<dyn DiskFile>,
    path: PathBuf,
    state: Arc<Mutex<State>>,
}

impl ForgetfulFileSystem {
    /// An empty file system.
    pub fn new() -> ForgetfulFileSystem {
        ForgetfulFileSystem::default()
    }

    /// The live system.
    fn live(&self) -> Arc<MemoryFileSystem> {
        Arc::clone(&locked(&self.live))
    }

    /// Fails the sync of a file whose path holds `matching` that comes
    /// after `skip` more such syncs, once.
    pub fn fail_sync(&self, matching: &str, skip: usize) {
        locked(&self.state).fail = Some((matching.to_owned(), skip));
    }

    /// Whether a sync is still to fail.
    pub fn armed(&self) -> bool {
        locked(&self.state).fail.is_some()
    }

    /// Whether `path` holds `matching`, each separator read as `/`, so a
    /// test names a file as it would on any platform.
    pub fn holds(path: &Path, matching: &str) -> bool {
        path.to_string_lossy().replace('\\', "/").contains(matching)
    }

    /// How many syncs of files whose path holds `matching` were asked for,
    /// failed or not.
    pub fn syncs_of(&self, matching: &str) -> usize {
        locked(&self.state).synced.iter().filter(|p| Self::holds(p, matching)).count()
    }

    /// The paths of the syncs that failed.
    pub fn failed(&self) -> Vec<PathBuf> {
        locked(&self.state).failed.clone()
    }

    /// How many pages are lost, read live and not durable.
    pub fn lost_pages(&self) -> usize {
        locked(&self.state).files.values().map(|f| f.lost.len()).sum()
    }

    /// A power loss. What is not durable is lost, and the live system is
    /// made again from the disk, each lost page read as `crash` says.
    ///
    /// # Errors
    ///
    /// A file system error making it again.
    pub fn crash(&self, crash: Crash) -> Result<()> {
        let made = MemoryFileSystem::new();
        let mut state = locked(&self.state);
        for dir in &state.dirs {
            made.create_dir_all(dir)?;
        }
        for (path, file) in &mut state.files {
            if crash == Crash::Zeros {
                zero_lost(file);
            }
            file.dirty.clear();
            file.lost.clear();
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                made.create_dir_all(parent)?;
            }
            made.open(path, OpenMode::CreateNew)?.write_all_at(&file.durable, 0)?;
        }
        state.fail = None;
        drop(state);
        *locked(&self.live) = Arc::new(made);
        Ok(())
    }
}

/// Zeros the lost pages of `file` its disk holds.
fn zero_lost(file: &mut Pages) {
    let size = u64::try_from(file.durable.len()).unwrap();
    for page in &file.lost {
        let from = usize::try_from(page.saturating_mul(PAGE).min(size)).unwrap();
        let to = usize::try_from(page.saturating_add(1).saturating_mul(PAGE).min(size)).unwrap();
        if let Some(bytes) = file.durable.get_mut(from..to) {
            bytes.fill(0);
        }
    }
}

impl FileSystem for ForgetfulFileSystem {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let inner = self.live().open(path, mode)?;
        if mode == OpenMode::CreateNew {
            locked(&self.state).files.insert(path.to_path_buf(), Pages::default());
        }
        Ok(Box::new(ForgetfulFile { inner, path: path.to_path_buf(), state: Arc::clone(&self.state) }))
    }

    fn remove(&self, path: &Path) -> Result<()> {
        self.live().remove(path)?;
        locked(&self.state).files.remove(path);
        Ok(())
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        self.live().exists(path)
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.live().create_dir_all(path)?;
        locked(&self.state).dirs.insert(path.to_path_buf());
        Ok(())
    }

    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.live().read_dir(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.live().rename(from, to)?;
        let moved = |path: PathBuf| {
            let rest = path.strip_prefix(from).ok().map(Path::to_path_buf);
            rest.map_or(path, |rest| if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
        };
        let mut state = locked(&self.state);
        state.files = std::mem::take(&mut state.files).into_iter().map(|(path, file)| (moved(path), file)).collect();
        state.dirs = std::mem::take(&mut state.dirs).into_iter().map(moved).collect();
        Ok(())
    }

    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.live().remove_tree(path)?;
        let mut state = locked(&self.state);
        state.files.retain(|kept, _| !kept.starts_with(path));
        state.dirs.retain(|kept| !kept.starts_with(path));
        Ok(())
    }

    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.live().sync_dir(path)
    }

    /// The lock file is made through `open`, so a crash keeps it.
    fn lock(&self, path: &Path) -> Result<FileLock> {
        if !self.exists(path)? {
            drop(self.open(path, OpenMode::CreateNew)?);
        }
        self.live().lock(path)
    }
}

impl ForgetfulFile {
    /// Marks the pages bytes `from` to `to` touch dirty.
    fn dirty(&self, from: u64, to: u64) {
        let mut state = locked(&self.state);
        let file = state.files.entry(self.path.clone()).or_default();
        file.dirty.extend(pages(from, to));
    }

    /// Whether this sync is the one to fail, counting it.
    fn fails(&self, state: &mut State) -> bool {
        state.synced.push(self.path.clone());
        let Some((matching, skip)) = state.fail.take() else { return false };
        if !ForgetfulFileSystem::holds(&self.path, &matching) {
            state.fail = Some((matching, skip));
            return false;
        }
        if skip > 0 {
            state.fail = Some((matching, skip.saturating_sub(1)));
            return false;
        }
        state.failed.push(self.path.clone());
        true
    }

    /// Writes the dirty pages of `file` and its size `size` to its disk.
    fn write_back(&self, file: &mut Pages, size: u64) -> Result<()> {
        let len = usize::try_from(size).unwrap_or(usize::MAX);
        file.durable.resize(len, 0);
        for page in std::mem::take(&mut file.dirty) {
            let from = page.saturating_mul(PAGE);
            if from >= size {
                continue;
            }
            let to = from.saturating_add(PAGE).min(size);
            let (start, end) = (usize::try_from(from).unwrap_or(usize::MAX), usize::try_from(to).unwrap_or(usize::MAX));
            if let Some(bytes) = file.durable.get_mut(start..end) {
                self.inner.read_exact_at(bytes, from)?;
            }
            file.lost.remove(&page);
        }
        file.lost.retain(|page| page.saturating_mul(PAGE) < size);
        Ok(())
    }
}

impl DiskFile for ForgetfulFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.inner.read_at(buf, offset)
    }

    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.inner.write_all_at(data, offset)?;
        self.dirty(offset, offset.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX)));
        Ok(())
    }

    fn size(&self) -> Result<u64> {
        self.inner.size()
    }

    /// The pages between the old size and the new are dirty, so a file cut
    /// and grown again writes zeros back where it was cut.
    fn set_size(&self, size: u64) -> Result<()> {
        let old = self.inner.size()?;
        self.inner.set_size(size)?;
        self.dirty(old.min(size), old.max(size));
        Ok(())
    }

    /// The dirty pages made durable, or, if this is the sync to fail, made
    /// clean and lost. A sync of `None` is no sync.
    fn sync(&self, durability: Durability) -> Result<()> {
        self.inner.sync(durability)?;
        if durability == Durability::None {
            return Ok(());
        }
        let size = self.inner.size()?;
        let mut state = locked(&self.state);
        let fails = self.fails(&mut state);
        let file = state.files.entry(self.path.clone()).or_default();
        if fails {
            let dirty = std::mem::take(&mut file.dirty);
            file.lost.extend(dirty);
            return Err(SqlError::new(Code::Io, "[TOOL] injected: the sync failed, and the pages it was writing are marked clean"));
        }
        self.write_back(file, size)
    }

    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The offset of page `n`.
    fn at(n: u64) -> u64 {
        n.saturating_mul(PAGE)
    }

    /// The index of page `n`'s first byte.
    fn byte(n: u64) -> usize {
        usize::try_from(at(n)).unwrap()
    }

    /// The bytes of `path` in `fs`.
    fn read(fs: &ForgetfulFileSystem, path: &str) -> Vec<u8> {
        let file = fs.open(Path::new(path), OpenMode::ReadOnly).unwrap();
        let mut bytes = vec![0; usize::try_from(file.size().unwrap()).unwrap()];
        file.read_exact_at(&mut bytes, 0).unwrap();
        bytes
    }

    /// A file of three pages, `a`, then `b` written over its middle page
    /// and `c` appended past them, whose sync is failed, then `d` appended
    /// in a page of its own and synced.
    fn written(fs: &ForgetfulFileSystem) {
        fs.create_dir_all(Path::new("/d")).unwrap();
        let file = fs.open(Path::new("/d/f"), OpenMode::CreateNew).unwrap();
        file.write_all_at(&vec![b'a'; byte(3)], 0).unwrap();
        file.sync(Durability::Full).unwrap();
        fs.fail_sync("/d/f", 0);
        file.write_all_at(&vec![b'b'; byte(1)], at(1)).unwrap();
        file.write_all_at(&vec![b'c'; byte(1)], at(3)).unwrap();
        assert_eq!(file.sync(Durability::Data).unwrap_err().code, Code::Io);
        assert!(!fs.armed(), "one sync fails");
        file.write_all_at(&vec![b'd'; byte(1)], at(4)).unwrap();
        file.sync(Durability::Data).unwrap();
    }

    /// Verifies: [TOOL] R-TEST-5, RULES.md D4320. A sync failed forgets
    /// the pages it was writing. They read live as written, and the next
    /// sync succeeds without them. After a crash a page written over reads
    /// as zeros or as it was when last made durable, as asked, and a page
    /// the file grew by reads as zeros. The page synced after is kept. A
    /// page written again after the failure is written back whole.
    #[test]
    fn a_failed_sync_forgets_what_it_was_writing() {
        for crash in [Crash::Zeros, Crash::Older] {
            let fs = ForgetfulFileSystem::new();
            written(&fs);
            assert_eq!(fs.failed(), [PathBuf::from("/d/f")]);
            assert_eq!((fs.lost_pages(), fs.syncs_of("/d/")), (2_usize, 3_usize));
            let live = read(&fs, "/d/f");
            assert_eq!((live[byte(1)], live[byte(3)], live[byte(4)]), (b'b', b'c', b'd'), "read live");
            fs.crash(crash).unwrap();
            let after = read(&fs, "/d/f");
            let over = if crash == Crash::Zeros { 0 } else { b'a' };
            assert_eq!((after[0], after[byte(1)], after[byte(3)], after[byte(4)]), (b'a', over, 0, b'd'), "{crash:?}");
        }
        let fs = ForgetfulFileSystem::new();
        written(&fs);
        let file = fs.open(Path::new("/d/f"), OpenMode::ReadWrite).unwrap();
        file.write_all_at(b"B", at(1)).unwrap();
        file.sync(Durability::Full).unwrap();
        assert_eq!(fs.lost_pages(), 1_usize, "the page written again is written back");
        fs.crash(Crash::Zeros).unwrap();
        let after = read(&fs, "/d/f");
        assert_eq!((after[byte(1)], after[byte(1).saturating_add(1)], after[byte(3)]), (b'B', b'b', 0));
    }
}
