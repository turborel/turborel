//! A file system a crash halts in a checkpoint, before or after the
//! checkpoint's image is recorded (RULES.md D4040).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use turborel::disk::io::{DiskFile, Durability, FileLock, FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};

use super::{CATALOG, DIR, copied};

/// Where in a checkpoint a crash comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// As the image is recorded, its capture prepared.
    BeforeImage,
    /// As the capture is committed, its image recorded.
    AfterImage,
}

/// The step a halt armed waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Armed {
    Off,
    /// The first write to the catalog.
    Catalog,
    /// The first write to a side file once the catalog is synced.
    Recorded,
    /// The first write to a side file.
    Side,
}

/// A file system in memory that, once armed, copies its directory as the
/// checkpoint reaches the step a halt names, as a crash there leaves it,
/// and fails that write once.
pub struct Halting {
    inner: MemoryFileSystem,
    armed: Mutex<Armed>,
    crashed: Mutex<Option<MemoryFileSystem>>,
}

impl Halting {
    /// One holding nothing, not armed.
    pub fn new() -> Arc<Halting> {
        Arc::new(Halting { inner: MemoryFileSystem::new(), armed: Mutex::new(Armed::Off), crashed: Mutex::new(None) })
    }

    /// Armed to halt at `halt`.
    pub fn arm(&self, halt: Halt) {
        *self.armed.lock().unwrap() = match halt {
            Halt::BeforeImage => Armed::Catalog,
            Halt::AfterImage => Armed::Recorded,
        };
    }

    /// What its directory held as it halted.
    pub fn crashed(&self) -> Arc<dyn FileSystem> {
        Arc::new(self.crashed.lock().unwrap().take().expect("the checkpoint halted"))
    }

    /// Fails `what` of the file at `path`, its directory copied first, if
    /// it is the step armed for. A sync of the catalog moves a halt after
    /// the image on to the side files' next write.
    fn step(&self, path: &Path, what: Step) -> Result<()> {
        let mut armed = self.armed.lock().unwrap();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let (catalog, side) = (name.starts_with(CATALOG), name.ends_with(".shadow0") || name.ends_with(".shadow1"));
        let halts = match (*armed, what) {
            (Armed::Catalog, _) => catalog,
            (Armed::Recorded, Step::Sync) if catalog => {
                *armed = Armed::Side;
                false
            }
            (Armed::Side, Step::Write) => side,
            _ => false,
        };
        if !halts {
            return Ok(());
        }
        *armed = Armed::Off;
        let copy = MemoryFileSystem::new();
        copied(&self.inner, &copy, Path::new(DIR));
        *self.crashed.lock().unwrap() = Some(copy);
        Err(SqlError::new(Code::Io, format!("halted at {}", path.display())))
    }
}

/// What a file is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Write,
    Sync,
}

/// A file of a `Halting`.
struct HaltingFile {
    fs: Arc<Halting>,
    path: PathBuf,
    file: Box<dyn DiskFile>,
}

impl DiskFile for HaltingFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        self.file.read_at(buf, offset)
    }
    fn write_all_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.fs.step(&self.path, Step::Write)?;
        self.file.write_all_at(data, offset)
    }
    fn size(&self) -> Result<u64> {
        self.file.size()
    }
    fn set_size(&self, size: u64) -> Result<()> {
        self.fs.step(&self.path, Step::Write)?;
        self.file.set_size(size)
    }
    fn sync(&self, durability: Durability) -> Result<()> {
        self.fs.step(&self.path, Step::Sync)?;
        self.file.sync(durability)
    }
    fn reserve(&self, size: u64) -> Result<()> {
        self.file.reserve(size)
    }
    fn write_captured_at(&self, data: &[u8], offset: u64) -> Result<()> {
        self.file.write_captured_at(data, offset)
    }
}

/// The halting file system, as a database is given it.
pub struct Halted(pub Arc<Halting>);

impl FileSystem for Halted {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if mode == OpenMode::CreateNew {
            self.0.step(path, Step::Write)?;
        }
        let file = self.0.inner.open(path, mode)?;
        Ok(Box::new(HaltingFile { fs: Arc::clone(&self.0), path: path.to_path_buf(), file }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.0.step(path, Step::Write)?;
        self.0.inner.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.0.inner.exists(path)
    }
    fn discard(&self, path: &Path) {
        self.0.inner.discard(path);
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.0.inner.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.0.step(to, Step::Write)?;
        self.0.inner.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.0.inner.remove_tree(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.0.inner.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.0.inner.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.0.inner.lock(path)
    }
}
