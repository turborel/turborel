//! A file system that counts its I/O, for tests that check how much a
//! component reads, writes and syncs (RULES.md R-TEST-10).
//!
//! `MeasuredFileSystem` wraps any `FileSystem`. Counting is lock-free. Each
//! counter takes one atomic addition, with no ordering between counters,
//! since a count read after the work it counts is exact.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::error::Result;

/// The counters of a measured file system, shared by every file it opened.
#[derive(Debug, Default)]
pub struct IoStats {
    opens: AtomicU64,
    reads: AtomicU64,
    bytes_read: AtomicU64,
    writes: AtomicU64,
    bytes_written: AtomicU64,
    syncs: AtomicU64,
    sync_nanos: AtomicU64,
    failures: AtomicU64,
}

/// The counters at one moment. Each one only grows; `since` gives the
/// activity between two moments.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IoCounts {
    /// Files opened, a file opened again counted again.
    pub opens: u64,
    /// Calls to `DiskFile::read_at` and `read_exact_at`.
    pub reads: u64,
    /// Bytes those calls returned.
    pub bytes_read: u64,
    /// Calls to `DiskFile::write_all_at`.
    pub writes: u64,
    /// Bytes those calls wrote.
    pub bytes_written: u64,
    /// Syncs that reached the device. These are a file's syncs with
    /// `Durability::Data` or `Full`, and every `FileSystem::sync_dir`.
    pub syncs: u64,
    /// Time spent in those syncs.
    pub sync_time: Duration,
    /// Operations of the file system or its files that failed.
    pub failures: u64,
}

impl IoStats {
    /// The counters now.
    pub fn snapshot(&self) -> IoCounts {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        IoCounts {
            opens: get(&self.opens),
            reads: get(&self.reads),
            bytes_read: get(&self.bytes_read),
            writes: get(&self.writes),
            bytes_written: get(&self.bytes_written),
            syncs: get(&self.syncs),
            sync_time: Duration::from_nanos(get(&self.sync_nanos)),
            failures: get(&self.failures),
        }
    }

    /// Records the outcome of an operation. A failure is counted as one,
    /// and a success as `count` says.
    fn record<T>(&self, outcome: Result<T>, count: impl FnOnce(&Self, &T)) -> Result<T> {
        match &outcome {
            Ok(value) => count(self, value),
            Err(_) => add(&self.failures, 1),
        }
        outcome
    }
}

impl IoCounts {
    /// The activity between `earlier` and these counts.
    #[must_use]
    pub fn since(&self, earlier: &IoCounts) -> IoCounts {
        IoCounts {
            opens: self.opens.saturating_sub(earlier.opens),
            reads: self.reads.saturating_sub(earlier.reads),
            bytes_read: self.bytes_read.saturating_sub(earlier.bytes_read),
            writes: self.writes.saturating_sub(earlier.writes),
            bytes_written: self.bytes_written.saturating_sub(earlier.bytes_written),
            syncs: self.syncs.saturating_sub(earlier.syncs),
            sync_time: self.sync_time.saturating_sub(earlier.sync_time),
            failures: self.failures.saturating_sub(earlier.failures),
        }
    }
}

/// Adds `n` to `counter`. It would wrap only after 2^64 bytes (16 EiB) or
/// operations, which no database reaches.
fn add(counter: &AtomicU64, n: u64) {
    counter.fetch_add(n, Ordering::Relaxed);
}

/// `n` bytes as a count.
fn bytes(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// \[DESIGN\] A file system whose I/O is counted in its `IoStats`.
pub struct MeasuredFileSystem {
    inner: Box<dyn FileSystem>,
    stats: Arc<IoStats>,
}

impl MeasuredFileSystem {
    /// `inner`, measured.
    pub fn new(inner: Box<dyn FileSystem>) -> Self {
        MeasuredFileSystem { inner, stats: Arc::new(IoStats::default()) }
    }

    /// Its counters, which every file it opens adds to.
    pub fn stats(&self) -> Arc<IoStats> {
        Arc::clone(&self.stats)
    }
}

impl FileSystem for MeasuredFileSystem {
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.inner.lock(path)
    }
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if std::env::var_os("TRACE_OPENS").is_some() {
            let bt = std::backtrace::Backtrace::force_capture().to_string();
            let frames: Vec<&str> = bt.lines().filter(|l| l.contains("turborel::") && !l.contains("measured")).take(14).map(str::trim).collect();
            eprintln!("OPEN {} <- {}", path.display(), frames.join(" < "));
        }
        let file = self.stats.record(self.inner.open(path, mode), |s, _| add(&s.opens, 1))?;
        Ok(Box::new(MeasuredFile { inner: file, stats: Arc::clone(&self.stats) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.stats.record(self.inner.remove(path), |_, ()| ())
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.stats.record(self.inner.exists(path), |_, _| ())
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.stats.record(self.inner.create_dir_all(path), |_, ()| ())
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.stats.record(self.inner.read_dir(path), |_, _| ())
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        let started = Instant::now();
        self.stats.record(self.inner.sync_dir(path), |s, ()| s.synced(started))
    }
    fn discard(&self, path: &Path) {
        self.inner.discard(path);
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.stats.record(self.inner.rename(from, to), |_, ()| ())
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.stats.record(self.inner.remove_tree(path), |_, ()| ())
    }
}

impl IoStats {
    /// Counts a sync to the device that began at `started`.
    fn synced(&self, started: Instant) {
        add(&self.syncs, 1);
        add(&self.sync_nanos, u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX));
    }
}

/// A file of a `MeasuredFileSystem`.
struct MeasuredFile {
    inner: Box<dyn DiskFile>,
    stats: Arc<IoStats>,
}

impl DiskFile for MeasuredFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.stats.record(self.inner.read_at(buf, offset), |s, &n| {
            add(&s.reads, 1);
            add(&s.bytes_read, bytes(n));
        })
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.stats.record(self.inner.write_all_at(data, offset), |s, ()| {
            add(&s.writes, 1);
            add(&s.bytes_written, bytes(data.len()));
        })
    }
    fn size(&self) -> Result<u64> {
        self.stats.record(self.inner.size(), |_, _| ())
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.stats.record(self.inner.set_size(size), |_, ()| ())
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
    fn write_captured_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.inner.write_captured_at(data, offset)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        let started = Instant::now();
        self.stats.record(self.inner.sync(durability), |s, ()| match durability {
            Durability::None => {}
            Durability::Data | Durability::Full => s.synced(started),
        })
    }
}

mod tests {
    use std::sync::Mutex;

    use turborel::error::{Code, SqlError};

    use super::*;

    /// A file system that answers a rename, a removal of a tree and a
    /// discard itself, noting each in `asked`, and refuses the rest.
    struct Own {
        asked: Arc<Mutex<Vec<&'static str>>>,
    }

    fn refused() -> SqlError {
        SqlError::new(Code::Io, "[DESIGN] not used")
    }

    impl FileSystem for Own {
        fn open(&self, _: &Path, _: OpenMode) -> Result<Box<dyn DiskFile>> {
            Err(refused())
        }
        fn remove(&self, _: &Path) -> Result<()> {
            Err(refused())
        }
        fn exists(&self, _: &Path) -> Result<bool> {
            Err(refused())
        }
        fn create_dir_all(&self, _: &Path) -> Result<()> {
            Err(refused())
        }
        fn read_dir(&self, _: &Path) -> Result<Vec<PathBuf>> {
            Err(refused())
        }
        fn sync_dir(&self, _: &Path) -> Result<()> {
            Err(refused())
        }
        fn lock(&self, _: &Path) -> Result<FileLock> {
            Err(refused())
        }
        fn rename(&self, _: &Path, _: &Path) -> Result<()> {
            self.asked.lock().unwrap().push("rename");
            Ok(())
        }
        fn remove_tree(&self, _: &Path) -> Result<()> {
            self.asked.lock().unwrap().push("remove_tree");
            Ok(())
        }
        fn discard(&self, _: &Path) {
            self.asked.lock().unwrap().push("discard");
        }
    }

    /// Verifies: [DESIGN] RULES.md D30, `MeasuredFileSystem`. A rename, a
    /// removal of a tree and a discard go to the file system it wraps, not
    /// to the operating system's. A regression test, because the trait's
    /// defaults it took went to `std::fs`, and failed on paths only the
    /// wrapped one holds.
    #[test]
    fn renames_and_removals_go_to_the_file_system_wrapped() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let measured = MeasuredFileSystem::new(Box::new(Own { asked: Arc::clone(&asked) }));
        let missing = Path::new("/no/such/directory/of/the/process");
        measured.rename(missing, Path::new("/no/such/other")).unwrap();
        measured.remove_tree(missing).unwrap();
        measured.discard(missing);
        assert_eq!(*asked.lock().unwrap(), ["rename", "remove_tree", "discard"]);
        assert_eq!(measured.stats().snapshot().failures, 0);
    }
}
