//! The database opened in this process, through a file system that counts,
//! for each kind of file, the reads its open makes, their bytes, the time
//! they took, and when the first and the last came. So the phases of an
//! open show as the files they read, in order: the catalog, the log, the
//! data file's pages, the segments of groups.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::error::Result;

use super::benches::harness::{Bench, Case, note};
use super::started;

/// The kinds of file, by the first part of a path within the directory.
const KINDS: [&str; 8] = ["catalog", "data", "shadow", "log", "groups", "undo", "plugins", "other"];

/// The kind of the file at `path` of the database in `dir`.
fn kind(dir: &Path, path: &Path) -> usize {
    let within = path.strip_prefix(dir).unwrap_or(path).to_string_lossy();
    let first = within.split(['/', '\\']).next().unwrap_or_default();
    let named = match first {
        f if f.starts_with("catalog") => "catalog",
        f if f.starts_with("data.shadow") => "shadow",
        "data" => "data",
        "log" => "log",
        "groups" => "groups",
        "undo" => "undo",
        "plugins" => "plugins",
        _ => "other",
    };
    KINDS.iter().position(|k| *k == named).unwrap()
}

/// What a kind of file was read for.
#[derive(Clone, Copy, Default)]
struct Reads {
    opens: u64,
    reads: u64,
    bytes: u64,
    took: Duration,
    first: Option<Duration>,
    last: Duration,
}

/// The counts of every kind, from the moment they began.
struct Counts {
    began: Instant,
    kinds: Mutex<[Reads; KINDS.len()]>,
}

impl Counts {
    fn read(&self, kind: usize, bytes: usize, started: Instant) {
        let (took, at) = (started.elapsed(), started.duration_since(self.began));
        let mut kinds = self.kinds.lock().unwrap();
        let r = &mut kinds[kind];
        r.reads += 1;
        r.bytes += bytes as u64;
        r.took += took;
        r.first.get_or_insert(at);
        r.last = at + took;
    }
}

/// A file system over another that counts its reads by kind of file.
struct Counting {
    inner: Arc<dyn FileSystem>,
    dir: PathBuf,
    counts: Arc<Counts>,
}

/// A file of it.
struct CountedFile {
    inner: Box<dyn DiskFile>,
    kind: usize,
    counts: Arc<Counts>,
}

impl DiskFile for CountedFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        let started = Instant::now();
        let read = self.inner.read_at(buf, offset)?;
        self.counts.read(self.kind, read, started);
        Ok(read)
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
    fn sync(&self, durability: Durability) -> Result<()> {
        self.inner.sync(durability)
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.inner.reserve(size)
    }
    fn write_captured_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.inner.write_captured_at(data, offset)
    }
}

impl FileSystem for Counting {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let kind = kind(&self.dir, path);
        self.counts.kinds.lock().unwrap()[kind].opens += 1;
        Ok(Box::new(CountedFile { inner: self.inner.open(path, mode)?, kind, counts: Arc::clone(&self.counts) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.inner.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.inner.exists(path)
    }
    fn discard(&self, path: &Path) {
        self.inner.discard(path);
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
}

/// Opens the database in `dir` in this process, counted, and closes it.
/// How long the open took, and the counts of its reads.
fn open_counted(dir: &Path) -> (Duration, [Reads; KINDS.len()], Duration) {
    let db = Database::new();
    let counts = Arc::new(Counts { began: Instant::now(), kinds: Mutex::new([Reads::default(); KINDS.len()]) });
    let fs: Arc<dyn FileSystem> =
        Arc::new(Counting { inner: db.file_system().unwrap(), dir: dir.to_path_buf(), counts: Arc::clone(&counts) });
    let began = Instant::now();
    db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
    let opened = began.elapsed();
    let kinds = *counts.kinds.lock().unwrap();
    let closing = Instant::now();
    db.close().unwrap();
    (opened, kinds, closing.elapsed())
}

/// Times the open of the database in `dir` in this process, its page cache
/// let go first, then with it kept, and notes what the last cold open read.
/// Each sample is the open alone, not the close after it.
pub fn time_embedded(bench: &Bench, dir: &Path) {
    let mut last = None;
    bench.measure_sampled(Case::new("embedded open, cold", "opens"), || {
        started::uncache(dir);
        let (opened, kinds, closed) = open_counted(dir);
        last = Some((opened, kinds, closed));
        vec![opened]
    });
    if let Some((opened, kinds, closed)) = last {
        note(&format!("last cold open {:.1} ms, its close {:.1} ms; its reads by kind of file:", ms(opened), ms(closed)));
        for (name, r) in KINDS.iter().zip(kinds).filter(|(_, r)| r.opens + r.reads > 0) {
            note(&format!(
                "  {name:<8} {:>5} opens {:>8} reads {:>10.2} MiB {:>9.1} ms reading, from {:>8.1} to {:>8.1} ms",
                r.opens,
                r.reads,
                r.bytes as f64 / f64::from(1u32 << 20),
                ms(r.took),
                ms(r.first.unwrap_or_default()),
                ms(r.last)
            ));
        }
    }
    bench.measure_sampled(Case::new("embedded open, warm", "opens"), || vec![open_counted(dir).0]);
}

/// `d` in milliseconds.
pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
