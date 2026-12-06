//! A file system that injects faults (RULES.md D30). It is the real file
//! system, with operations that fail, writes that are torn, or writes that
//! are slow, when a rule says so. The tests of the storage foundation's
//! failure paths use it to see what each component does when an open,
//! read, write, sync or removal fails.
//!
//! It notes each file's size at its last sync and what each write since
//! wrote over. So a test of what a failure of the system loses can cut a
//! file back to its last sync, whether the writes grew it or wrote over
//! bytes in it, as a log's records do over the zeros filled ahead of them.
//! It also notes each sync's durability, for the tests of what is synced
//! how.
//!
//! When TURBOREL_TEST_STORE says, the file system under the faults is a
//! store's, a process of its own (RULES.md D1544), so the tests of failure
//! paths reach their files through the store. A process that opens the
//! store after loses what no sync made durable, so a file is not cut back.
//! A test of a part alone, a log, a pager or a block file outside any
//! database's directory, keeps its files on the disk whatever the variable
//! says (`FaultyFs::local`), as a store keeps only databases' directories.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use turborel::disk::io::{DiskFile, Durability, FileSystem, OpenMode, OsFileSystem};
use turborel::error::{Code, Result, SqlError};

/// Writes since a file's last sync, each with where it wrote and what was
/// there.
type Overwritten = Vec<(u64, Vec<u8>)>;

/// The operations a rule can match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Open,
    Read,
    Write,
    Size,
    SetSize,
    Sync,
    Remove,
    ReadDir,
    SyncDir,
}

/// What a matched operation does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// It fails, doing nothing.
    Fail,
    /// A write writes the first half of its bytes, then fails.
    Tear,
    /// A write waits this long, then succeeds. It holds a thread inside one
    /// while another runs.
    Delay(Duration),
}

/// Which operations a fault takes, and what it does to them.
#[derive(Debug, Clone)]
pub struct Rule {
    op: Op,
    /// Only on paths containing this.
    path: Option<String>,
    /// Never on paths containing this.
    except: Option<String>,
    /// Only reads and writes at or past this byte offset, and before `below`.
    from_offset: u64,
    below: u64,
    /// Matching operations let through before the first fault.
    skip: usize,
    /// Faults to inject; `None` for every match from then on.
    times: Option<usize>,
    effect: Effect,
}

impl Rule {
    /// Every `op` fails.
    pub fn fail(op: Op) -> Rule {
        Rule { op, path: None, except: None, from_offset: 0, below: u64::MAX, skip: 0, times: None, effect: Effect::Fail }
    }

    /// Every write is torn.
    pub fn tear() -> Rule {
        Rule { effect: Effect::Tear, ..Rule::fail(Op::Write) }
    }

    /// Every write waits `pause`, then succeeds.
    pub fn delay(pause: Duration) -> Rule {
        Rule { effect: Effect::Delay(pause), ..Rule::fail(Op::Write) }
    }

    /// Only on paths containing `part`, its directories parted by `/` on
    /// every platform.
    pub fn on(mut self, part: &str) -> Rule {
        self.path = Some(part.to_owned());
        self
    }

    /// Never on paths containing `part`, its directories parted by `/` on
    /// every platform.
    pub fn except(mut self, part: &str) -> Rule {
        self.except = Some(part.to_owned());
        self
    }

    /// Only reads and writes at or past byte `offset`.
    pub fn at_or_past(mut self, offset: u64) -> Rule {
        self.from_offset = offset;
        self
    }

    /// Only reads and writes before byte `offset`.
    pub fn below(mut self, offset: u64) -> Rule {
        self.below = offset;
        self
    }

    /// After letting `n` matching operations through.
    pub fn after(mut self, n: usize) -> Rule {
        self.skip = n;
        self
    }

    /// `n` times only.
    pub fn times(mut self, n: usize) -> Rule {
        self.times = Some(n);
        self
    }
}

/// The rules in force, and the faults injected so far.
#[derive(Default)]
pub struct Faults {
    rules: Mutex<Vec<Rule>>,
    injected: AtomicUsize,
    /// The size of each file synced, as its last sync left it.
    synced: Mutex<HashMap<PathBuf, u64>>,
    /// The bytes each write since a file's last sync wrote over, in order,
    /// each with where and what was there.
    unsynced: Mutex<HashMap<PathBuf, Overwritten>>,
    /// Each sync of a file done, in order, with its path and durability.
    syncs: Mutex<Vec<(PathBuf, Durability)>>,
    /// Whether the files are a store's, which holds nothing no sync made
    /// durable.
    stored: bool,
}

impl Faults {
    /// Adds `rule`.
    pub fn inject(&self, rule: Rule) {
        self.rules.lock().unwrap().push(rule);
    }

    /// Removes every rule.
    pub fn clear(&self) {
        self.rules.lock().unwrap().clear();
    }

    /// Faults injected so far.
    pub fn injected(&self) -> usize {
        self.injected.load(Ordering::SeqCst)
    }

    /// Each sync of a file done so far, its path and durability, in order;
    /// and forgets them.
    pub fn take_syncs(&self) -> Vec<(PathBuf, Durability)> {
        std::mem::take(&mut *self.syncs.lock().unwrap())
    }

    /// Cuts the file at `path` to the size its last sync left it, 0 if none
    /// did, as a failure of the system leaves a file appended to. What no sync
    /// covered is lost.
    pub fn cut_to_synced(&self, path: &Path) {
        if self.stored {
            return;
        }
        let size = self.synced.lock().unwrap().get(path).copied().unwrap_or(0);
        let file = OsFileSystem.open(path, OpenMode::ReadWrite).unwrap();
        // Bytes written over since, put back as they were, the last first.
        let overwritten = self.unsynced.lock().unwrap().remove(path).unwrap_or_default();
        for (offset, old) in overwritten.iter().rev() {
            file.write_all_at(old, *offset).unwrap();
        }
        file.set_size(size).unwrap();
    }

    /// Notes what a write of `len` bytes at `offset` to `inner`, at `path`, is
    /// about to write over, none past the end of the file.
    fn note_write(&self, path: &Path, inner: &dyn DiskFile, (offset, len): (u64, usize)) -> Result<()> {
        let end = inner.size()?.min(offset.saturating_add(u64::try_from(len).unwrap()));
        let mut old = vec![0; usize::try_from(end.saturating_sub(offset)).unwrap()];
        if !old.is_empty() {
            inner.read_exact_at(&mut old, offset)?;
        }
        self.unsynced.lock().unwrap().entry(path.to_path_buf()).or_default().push((offset, old));
        Ok(())
    }

    /// The effect for `op` on `path` at `offset`, if a rule fires. The rule
    /// counts the match, and is used up when its faults are.
    fn fires(&self, op: Op, path: &Path, offset: u64) -> Option<Effect> {
        let mut rules = self.rules.lock().unwrap();
        // Windows parts directories by `\`: a rule's `/` matches either.
        let shown = path.to_string_lossy().replace('\\', "/");
        let index = rules.iter().position(|r| {
            let named = r.path.as_deref().is_none_or(|p| shown.contains(p)) && !r.except.as_deref().is_some_and(|p| shown.contains(p));
            r.op == op && (r.from_offset..r.below).contains(&offset) && named
        })?;
        let rule = &mut rules[index];
        if rule.skip > 0 {
            rule.skip -= 1;
            return None;
        }
        let effect = rule.effect;
        match &mut rule.times {
            Some(1) => {
                rules.remove(index);
            }
            Some(n) => *n -= 1,
            None => {}
        }
        self.injected.fetch_add(1, Ordering::SeqCst);
        Some(effect)
    }
}

/// The error a fault returns.
fn injected(op: Op, path: &Path) -> SqlError {
    SqlError::new(Code::Io, format!("injected: {op:?} of {} failed", path.display()))
}

/// The real file system, or the store's when the tests run over one, with
/// `faults`.
pub struct FaultyFs {
    pub faults: Arc<Faults>,
    inner: Arc<dyn FileSystem>,
}

impl FaultyFs {
    /// A faulty file system and its faults, to inject into.
    pub fn with_faults() -> (Arc<dyn FileSystem>, Arc<Faults>) {
        match crate::database::test_store() {
            Some(_) => Self::over(crate::database::after_crash(), true),
            None => Self::local(),
        }
    }

    /// A faulty file system of the disk's files and its faults, whatever
    /// TURBOREL_TEST_STORE says, for a test of a part alone, outside any
    /// database's directory.
    pub fn local() -> (Arc<dyn FileSystem>, Arc<Faults>) {
        Self::over(Arc::new(OsFileSystem), false)
    }

    /// `inner` with faults, its files a store's if `stored`.
    fn over(inner: Arc<dyn FileSystem>, stored: bool) -> (Arc<dyn FileSystem>, Arc<Faults>) {
        let faults = Arc::new(Faults { stored, ..Faults::default() });
        (Arc::new(FaultyFs { faults: Arc::clone(&faults), inner }), faults)
    }

    fn check(&self, op: Op, path: &Path) -> Result<()> {
        match self.faults.fires(op, path, 0) {
            Some(_) => Err(injected(op, path)),
            None => Ok(()),
        }
    }
}

impl FileSystem for FaultyFs {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        self.check(Op::Open, path)?;
        Ok(Box::new(FaultyFile { inner: self.inner.open(path, mode)?, path: path.to_path_buf(), faults: Arc::clone(&self.faults) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.check(Op::Remove, path)?;
        self.inner.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.inner.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.inner.remove_tree(path)
    }
    fn lock(&self, path: &Path) -> Result<turborel::disk::io::FileLock> {
        self.inner.lock(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.check(Op::ReadDir, path)?;
        self.inner.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.check(Op::SyncDir, path)?;
        self.inner.sync_dir(path)
    }
    fn versions(&self) -> Option<&dyn turborel::disk::store::Versions> {
        self.inner.versions()
    }
}

/// A file of a `FaultyFs`.
struct FaultyFile {
    inner: Box<dyn DiskFile>,
    path: PathBuf,
    faults: Arc<Faults>,
}

impl FaultyFile {
    fn check(&self, op: Op) -> Result<()> {
        match self.faults.fires(op, &self.path, 0) {
            Some(_) => Err(injected(op, &self.path)),
            None => Ok(()),
        }
    }
}

impl DiskFile for FaultyFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        match self.faults.fires(Op::Read, &self.path, offset) {
            Some(_) => Err(injected(Op::Read, &self.path)),
            None => self.inner.read_at(buf, offset),
        }
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        let fired = self.faults.fires(Op::Write, &self.path, offset);
        if fired != Some(Effect::Fail) {
            self.faults.note_write(&self.path, &*self.inner, (offset, data.len()))?;
        }
        match fired {
            Some(Effect::Tear) => {
                self.inner.write_all_at(&data[..data.len().div_euclid(2)], offset)?;
                Err(injected(Op::Write, &self.path))
            }
            Some(Effect::Fail) => Err(injected(Op::Write, &self.path)),
            Some(Effect::Delay(pause)) => {
                std::thread::sleep(pause);
                self.inner.write_all_at(data, offset)
            }
            None => self.inner.write_all_at(data, offset),
        }
    }
    fn size(&self) -> Result<u64> {
        self.check(Op::Size)?;
        self.inner.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.check(Op::SetSize)?;
        self.inner.set_size(size)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.check(Op::Sync)?;
        self.inner.sync(durability)?;
        let size = self.inner.size()?;
        self.faults.synced.lock().unwrap().insert(self.path.clone(), size);
        self.faults.unsynced.lock().unwrap().remove(&self.path);
        self.faults.syncs.lock().unwrap().push((self.path.clone(), durability));
        Ok(())
    }
}
