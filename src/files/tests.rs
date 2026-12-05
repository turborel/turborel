//! Unit tests of the file manager (RULES.md R-TEST-1). They cover the limit
//! of open files kept by closing the one used least recently, a file opened again
//! as it is next used, a file waiting while every open one is in use, a
//! file with writes not yet synced synced before it is closed and a failed
//! sync kept for its next, the order eviction tries files in, the counts
//! shown, and the fence of its files.

use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::diagnostics::{Diagnostics, Event};
use crate::disk::memory::MemoryFileSystem;

/// A manager of a file system in memory, of at most `limit` open files.
fn manager(limit: usize) -> (FileManager, Arc<Registry>) {
    let registry = Arc::new(Registry::default());
    registry.set_limit(limit);
    (FileManager::over(Arc::new(MemoryFileSystem::new()), Arc::clone(&registry)), registry)
}

/// Verifies: [DESIGN] RULES.md D56. Past the limit, the file used least
/// recently is closed to open another; each is opened again as it is
/// next used, what was written in it kept; no more than the limit are
/// ever open; each is shown, open or not, with its counts.
#[test]
fn files_past_the_limit_close_the_one_used_least_recently() {
    let (fs, registry) = manager(2);
    let files: Vec<Box<dyn DiskFile>> = ["/a", "/b", "/c"].iter().map(|p| fs.open(Path::new(p), OpenMode::CreateNew).unwrap()).collect();
    assert_eq!(registry.open.load(Ordering::Acquire), 2, "the limit kept");
    let open = |p: &str| registry.infos().iter().any(|i| i.path == Path::new(p) && i.open);
    assert!(!open("/a") && open("/b") && open("/c"), "/a, used least recently, closed");
    files[0].write_all_at(b"kept", 0).unwrap();
    assert!(open("/a") && !open("/b"), "/a opened again, /b closed for it");
    for file in &files {
        file.sync(Durability::Full).unwrap();
    }
    let mut back = [0_u8; 4];
    files[0].read_exact_at(&mut back, 0).unwrap();
    assert_eq!(&back, b"kept");
    assert!(registry.open.load(Ordering::Acquire) <= 2);
    let a = registry.infos().into_iter().find(|i| i.path == Path::new("/a")).unwrap();
    assert_eq!((a.reads, a.writes, a.syncs), (1, 1, 1));
    drop(files);
    assert_eq!((registry.open.load(Ordering::Acquire), registry.infos().len()), (0, 0), "all closed and gone");
}

/// Verifies: [DESIGN] RULES.md D56. Of no limit, 0, every file stays open.
#[test]
fn no_limit_keeps_every_file_open() {
    let (fs, registry) = manager(0);
    let files: Vec<Box<dyn DiskFile>> = (0..5_u32).map(|n| fs.open(Path::new(&format!("/{n}")), OpenMode::CreateNew).unwrap()).collect();
    assert_eq!(registry.open.load(Ordering::Acquire), 5);
    assert!(registry.infos().iter().all(|i| i.open));
    drop(files);
}

/// Verifies: [DESIGN] RULES.md D56. While every open file is in use, a file
/// that needs a descriptor waits until one is done, then takes its place.
#[test]
fn a_file_waits_while_every_open_one_is_in_use() {
    let (fs, registry) = manager(1);
    let first = fs.open(Path::new("/one"), OpenMode::CreateNew).unwrap();
    // As a read of it in progress holds it.
    let handle = registry.locked().values().next().and_then(Weak::upgrade).unwrap();
    let in_use = handle.file.read().unwrap();
    let opening = std::thread::spawn(move || fs.open(Path::new("/two"), OpenMode::CreateNew).map(|_| ()));
    std::thread::sleep(Duration::from_millis(30));
    assert!(!opening.is_finished(), "it waits");
    drop(in_use);
    opening.join().unwrap().unwrap();
    assert!(registry.open.load(Ordering::Acquire) <= 1);
    drop((handle, first));
}

/// Verifies: [DESIGN] RULES.md D56. Closing the database closes every
/// file's descriptor but one being read or written, which it tells; after,
/// no file is opened, nor opened again (SQLCODE -910).
#[test]
fn closing_closes_every_file_and_opens_none_after() {
    let (fs, registry) = manager(0);
    let files: Vec<Box<dyn DiskFile>> = ["/a", "/b"].iter().map(|p| fs.open(Path::new(p), OpenMode::CreateNew).unwrap()).collect();
    let busy = registry.locked().values().filter_map(Weak::upgrade).find(|h| h.path == Path::new("/b")).unwrap();
    let reading = busy.file.read().unwrap();
    assert_eq!(registry.close_all(), vec![Path::new("/b").to_path_buf()], "the one in use told");
    drop(reading);
    assert_eq!(registry.open.load(Ordering::Acquire), 1);
    let code = |r: Result<()>| r.err().map(|e| e.code);
    assert_eq!(code(files[0].write_all_at(b"x", 0)), Some(Code::Api), "not opened again");
    assert_eq!(code(fs.open(Path::new("/c"), OpenMode::CreateNew).map(drop)), Some(Code::Api));
    assert_eq!(registry.close_all(), Vec::<PathBuf>::new());
    assert_eq!(registry.open.load(Ordering::Acquire), 0);
}

/// Verifies: [DESIGN] RULES.md D56. A file noted, not the database's, is
/// shown as noted while its note lives, open as told, with the reads,
/// writes and syncs it is told; not under the limit; gone as it is dropped.
#[test]
fn a_file_noted_is_shown_while_its_note_lives() {
    let (_, registry) = manager(1);
    let noted = registry.note(Path::new("/server.log"), true);
    noted.read();
    noted.wrote();
    noted.synced();
    noted.set_open(false);
    let shown = registry.infos();
    assert_eq!(shown.iter().map(|f| (f.noted, f.open, f.reads, f.writes, f.syncs)).collect::<Vec<_>>(), [(true, false, 1, 1, 1)]);
    assert_eq!(registry.open.load(Ordering::Acquire), 0, "not under the limit");
    drop(noted);
    assert_eq!(registry.infos(), Vec::<FileInfo>::new());
}

/// A sink keeping the events it is told.
#[derive(Default)]
struct Told(Mutex<Vec<Event>>);

impl Diagnostics for Told {
    fn event(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

/// Verifies: [DESIGN] RULES.md D56. More files opened again in a minute
/// than FILES.MAX_OPEN is told once, as a warning naming the count and the
/// limit; told again only a minute after; and a file nothing needs that
/// cannot be removed is told as a failure.
#[test]
fn reopens_past_the_limit_and_files_not_discarded_are_told() {
    let (fs, registry) = manager(1);
    let told = Arc::new(Told::default());
    let sink: Arc<dyn Diagnostics> = told.clone();
    registry.telling(sink);
    let files: Vec<Box<dyn DiskFile>> = ["/a", "/b"].iter().map(|p| fs.open(Path::new(p), OpenMode::CreateNew).unwrap()).collect();
    for _ in 0..3_u32 {
        for file in &files {
            file.write_all_at(b"x", 0).unwrap();
        }
    }
    let warned = |t: &Told| t.0.lock().unwrap().iter().filter(|e| matches!(e, Event::FilesReopened { .. })).count();
    assert_eq!(warned(&told), 1, "once in the minute");
    assert!(matches!(told.0.lock().unwrap().first(), Some(Event::FilesReopened { reopened: 2, limit: 1 })));
    let later = std::time::Instant::now().checked_add(Duration::from_secs(61)).unwrap();
    registry.reopened(later);
    registry.reopened(later);
    assert_eq!(warned(&told), 2, "again a minute after");
    fs.discard(Path::new("/missing"));
    let last = told.0.lock().unwrap().last().cloned();
    let Some(Event::Failed(failed)) = last else { panic!("{last:?}") };
    assert_eq!(failed.code, Code::Io);
}

/// What `Syncing` files share, which is each sync done, by path and
/// durability, and the path whose syncs fail.
#[derive(Default)]
struct Syncs {
    done: Mutex<Vec<(PathBuf, Durability)>>,
    failing: Mutex<Option<PathBuf>>,
}

/// A file system in memory noting each sync of its files, those of one
/// path failing while it is told so.
struct Syncing {
    inner: MemoryFileSystem,
    syncs: Arc<Syncs>,
}

impl FileSystem for Syncing {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        let inner = self.inner.open(path, mode)?;
        Ok(Box::new(SyncingFile { inner, path: path.to_path_buf(), syncs: Arc::clone(&self.syncs) }))
    }
    fn remove(&self, path: &Path) -> Result<()> {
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

/// A file of a `Syncing` file system.
struct SyncingFile {
    inner: Box<dyn DiskFile>,
    path: PathBuf,
    syncs: Arc<Syncs>,
}

impl DiskFile for SyncingFile {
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
    fn sync(&self, durability: Durability) -> Result<()> {
        let failing = self.syncs.failing.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if failing.as_ref() == Some(&self.path) {
            return Err(SqlError::new(Code::Io, format!("lost: {}", self.path.display())));
        }
        self.syncs.done.lock().unwrap_or_else(PoisonError::into_inner).push((self.path.clone(), durability));
        self.inner.sync(durability)
    }
}

/// A manager of a `Syncing` file system, of at most `limit` open files,
/// telling a `Told`.
fn syncing(limit: usize) -> (FileManager, Arc<Registry>, Arc<Syncs>, Arc<Told>) {
    let registry = Arc::new(Registry::default());
    registry.set_limit(limit);
    let told = Arc::new(Told::default());
    let sink: Arc<dyn Diagnostics> = told.clone();
    registry.telling(sink);
    let syncs = Arc::new(Syncs::default());
    let fs = Syncing { inner: MemoryFileSystem::new(), syncs: Arc::clone(&syncs) };
    (FileManager::over(Arc::new(fs), Arc::clone(&registry)), registry, syncs, told)
}

/// Whether the file at `path` is open now.
fn is_open(registry: &Registry, path: &str) -> bool {
    registry.infos().iter().any(|i| i.path == Path::new(path) && i.open)
}

/// Verifies: [DESIGN] RULES.md D56. A file with writes not yet synced is
/// synced (`Durability::Data`) before it is closed for another, so no
/// writeback error is lost with its descriptor. One synced since is closed
/// with no sync, and a sync of no durability leaves it to be synced.
/// Regression test (R-TEST-7). A file was closed with its writes unsynced.
#[test]
fn a_file_with_writes_not_synced_is_synced_before_it_is_closed() {
    let (fs, registry, syncs, _) = syncing(1);
    let a = fs.open(Path::new("/a"), OpenMode::CreateNew).unwrap();
    a.write_all_at(b"data", 0).unwrap();
    a.sync(Durability::None).unwrap();
    let b = fs.open(Path::new("/b"), OpenMode::CreateNew).unwrap();
    assert!(!is_open(&registry, "/a"));
    assert_eq!(*syncs.done.lock().unwrap(), [(PathBuf::from("/a"), Durability::None), (PathBuf::from("/a"), Durability::Data)]);
    b.set_size(8_u64).unwrap();
    b.sync(Durability::Full).unwrap();
    syncs.done.lock().unwrap().clear();
    a.write_all_at(b"more", 0).unwrap();
    assert!(!is_open(&registry, "/b"), "/b closed for /a");
    assert_eq!(*syncs.done.lock().unwrap(), [], "/b synced already");
    let shown = registry.infos().into_iter().find(|i| i.path == Path::new("/a")).unwrap();
    assert_eq!(shown.syncs, 2, "the sync before closing counted");
}

/// Verifies: [DESIGN] RULES.md D56. Past the limit, a file with no writes
/// not yet synced is closed before one with, though that one was used
/// less recently. Regression test (R-TEST-7). The one used least recently
/// was closed, its writes unsynced.
#[test]
fn files_synced_are_closed_before_files_not() {
    let (fs, registry, syncs, _) = syncing(2);
    let a = fs.open(Path::new("/a"), OpenMode::CreateNew).unwrap();
    a.write_all_at(b"data", 0).unwrap();
    let b = fs.open(Path::new("/b"), OpenMode::CreateNew).unwrap();
    b.write_all_at(b"data", 0).unwrap();
    b.sync(Durability::Data).unwrap();
    let c = fs.open(Path::new("/c"), OpenMode::CreateNew).unwrap();
    assert!(is_open(&registry, "/a") && !is_open(&registry, "/b"), "/b closed, not /a");
    assert_eq!(*syncs.done.lock().unwrap(), [(PathBuf::from("/b"), Durability::Data)], "/a not synced");
    drop((a, b, c));
}

/// Verifies: [DESIGN] RULES.md D56. A file whose sync fails as it is to be
/// closed stays open, and another is closed in its place. The failure is
/// told once. The file's next sync of some durability returns it, though a
/// sync then would succeed, so no sync stands for the writes lost. The one
/// after succeeds. Regression test (R-TEST-7). A file was closed with its
/// writes unsynced, and a sync of it opened again succeeded.
#[test]
fn a_failed_sync_before_closing_keeps_the_file_open_and_fails_its_next_sync() {
    let (fs, registry, syncs, told) = syncing(2);
    let a = fs.open(Path::new("/a"), OpenMode::CreateNew).unwrap();
    a.write_all_at(b"data", 0).unwrap();
    let b = fs.open(Path::new("/b"), OpenMode::CreateNew).unwrap();
    b.write_all_at(b"data", 0).unwrap();
    *syncs.failing.lock().unwrap() = Some(PathBuf::from("/a"));
    let c = fs.open(Path::new("/c"), OpenMode::CreateNew).unwrap();
    assert!(is_open(&registry, "/a") && !is_open(&registry, "/b"), "/a kept open, /b synced and closed");
    let failures = |t: &Told| t.0.lock().unwrap().iter().filter(|e| matches!(e, Event::Failed(_))).count();
    assert_eq!(failures(&told), 1);
    // /b is opened again. /a's sync is tried again and fails again, and is
    // not told again.
    b.write_all_at(b"data", 0).unwrap();
    assert!(is_open(&registry, "/a") && !is_open(&registry, "/c"));
    assert_eq!(failures(&told), 1);
    *syncs.failing.lock().unwrap() = None;
    a.sync(Durability::None).unwrap();
    let lost = a.sync(Durability::Full).unwrap_err();
    assert_eq!((lost.code, lost.msg.as_str()), (Code::Io, "lost: /a"));
    a.sync(Durability::Full).unwrap();
    drop((a, b, c));
}

/// Verifies: [DESIGN] RULES.md D56. What the manager does not open it
/// passes to the file system it wraps. Directories are made, listed and
/// synced, and files looked for, locked and removed. A file opened again
/// after it was closed for another reads back what was written in it.
#[test]
fn the_manager_passes_the_rest_to_its_file_system() {
    let (fs, registry, _, _) = syncing(1);
    fs.create_dir_all(Path::new("/d")).unwrap();
    let a = fs.open(Path::new("/d/a"), OpenMode::CreateNew).unwrap();
    a.write_all_at(b"data", 0).unwrap();
    let lock = fs.lock(Path::new("/d/lock")).unwrap();
    assert!(fs.exists(Path::new("/d/a")).unwrap());
    assert_eq!(fs.read_dir(Path::new("/d")).unwrap().len(), 2);
    fs.sync_dir(Path::new("/d")).unwrap();
    let b = fs.open(Path::new("/d/b"), OpenMode::CreateNew).unwrap();
    assert!(!is_open(&registry, "/d/a"));
    let mut back = [0_u8; 4];
    a.read_exact_at(&mut back, 0).unwrap();
    assert_eq!((&back, a.size().unwrap()), (b"data", 4_u64));
    drop((a, b, lock));
    fs.remove(Path::new("/d/a")).unwrap();
    assert!(!fs.exists(Path::new("/d/a")).unwrap());
}

/// Verifies: [DESIGN] RULES.md D56. Closing the database syncs a file with
/// writes not yet synced before it closes it; if that sync fails, the
/// failure is told and the file closed all the same.
#[test]
fn closing_syncs_files_with_writes_not_synced() {
    let (fs, registry, syncs, told) = syncing(0);
    let a = fs.open(Path::new("/a"), OpenMode::CreateNew).unwrap();
    a.write_all_at(b"data", 0).unwrap();
    let b = fs.open(Path::new("/b"), OpenMode::CreateNew).unwrap();
    b.write_all_at(b"data", 0).unwrap();
    let c = fs.open(Path::new("/c"), OpenMode::CreateNew).unwrap();
    *syncs.failing.lock().unwrap() = Some(PathBuf::from("/b"));
    assert_eq!(registry.close_all(), Vec::<PathBuf>::new());
    assert_eq!(registry.open.load(Ordering::Acquire), 0, "all closed");
    assert_eq!(*syncs.done.lock().unwrap(), [(PathBuf::from("/a"), Durability::Data)], "/c had nothing to sync");
    let last = told.0.lock().unwrap().last().cloned();
    let Some(Event::Failed(failed)) = last else { panic!("{last:?}") };
    assert_eq!(failed.msg, "lost: /b");
    drop((a, b, c));
}

/// A file system in memory whose locks another opener takes as `taken`
/// says.
struct Taken(MemoryFileSystem, Arc<AtomicBool>);

impl FileSystem for Taken {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        self.0.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.0.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.0.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.0.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.0.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.0.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.0.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.0.sync_dir(path)
    }
    fn lock(&self, _path: &Path) -> Result<FileLock> {
        let taken = Arc::clone(&self.1);
        Ok(FileLock::taken_over((), Arc::new(move || !taken.load(Ordering::Acquire))))
    }
}

/// Verifies: [DESIGN] RULES.md D56. The fence lets a change through while
/// the lock is held and the database open, and refuses every change after
/// either fails. The pairs of `!lost && !shut` each toggle one. For lost
/// it is (false, false) against (true, false), and for shut it is (false,
/// false) against (false, true). A lock no opener may take is never lost.
#[test]
fn the_fence_refuses_changes_once_the_lock_is_taken_or_closed() {
    let taken = Arc::new(AtomicBool::new(false));
    let registry = Arc::new(Registry::default());
    let fs = FileManager::over(Arc::new(Taken(MemoryFileSystem::new(), Arc::clone(&taken))), Arc::clone(&registry));
    let _lock = fs.lock(Path::new("/lock")).unwrap();
    let file = fs.open(Path::new("/a"), OpenMode::CreateNew).unwrap();
    file.write_all_at(b"ok", 0).unwrap();
    assert!(!registry.is_fenced(), "(false, false): held and open");
    taken.store(true, Ordering::Release);
    assert_eq!(file.write_all_at(b"no", 0).unwrap_err().code, Code::Io, "(true, false): taken");
    taken.store(false, Ordering::Release);
    assert!(registry.is_fenced(), "never got back");
    for change in [file.sync(Durability::Full), file.set_size(0), fs.remove(Path::new("/a"))] {
        assert_eq!(change.unwrap_err().code, Code::Io);
    }
    assert!(fs.open(Path::new("/b"), OpenMode::CreateNew).is_err(), "nor one created");
    let mut back = [0_u8; 2];
    file.read_exact_at(&mut back, 0).unwrap();
    assert_eq!(&back, b"ok", "read still");
    let (closing, closed) = manager(0);
    drop(closing.open(Path::new("/a"), OpenMode::CreateNew).unwrap());
    closed.close_all();
    assert_eq!(closing.remove(Path::new("/a")).unwrap_err().code, Code::Api, "(false, true): closed");
    assert!(closing.exists(Path::new("/a")).unwrap(), "not removed");
}

/// A file system in memory whose process holds at most `.2` descriptors,
/// those the registry `.1` counts open. As the system does once a process
/// has none left, it refuses an open past them (SQLCODE -918).
struct Scarce(MemoryFileSystem, Arc<Registry>, usize);

impl FileSystem for Scarce {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        if self.1.open.load(Ordering::Acquire) > self.2 {
            return Err(crate::disk::io::not_opened(path, &std::io::Error::from_raw_os_error(if cfg!(windows) { 4 } else { 24 })));
        }
        self.0.open(path, mode)
    }
    fn remove(&self, path: &Path) -> Result<()> {
        self.0.remove(path)
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        self.0.exists(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.0.rename(from, to)
    }
    fn remove_tree(&self, path: &Path) -> Result<()> {
        self.0.remove_tree(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.0.create_dir_all(path)
    }
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        self.0.read_dir(path)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.0.sync_dir(path)
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.0.lock(path)
    }
}

/// Verifies: [DESIGN] RULES.md D1136. A process with fewer descriptors
/// than FILES.MAX_OPEN lets be open still opens every file it needs, as a
/// file of the database's not in use gives its descriptor up for each,
/// what was written in each kept; with no file of its own to close, the
/// open fails with SQLCODE -918; another failure to open is returned as
/// it was, SQLCODE -915.
#[test]
fn a_process_out_of_descriptors_closes_a_file_of_its_own() {
    let registry = Arc::new(Registry::default());
    let fs = FileManager::over(Arc::new(Scarce(MemoryFileSystem::new(), Arc::clone(&registry), 2)), Arc::clone(&registry));
    let files: Vec<Box<dyn DiskFile>> = (0..5_u8).map(|n| fs.open(Path::new(&format!("/{n}")), OpenMode::CreateNew).unwrap()).collect();
    assert!(registry.open.load(Ordering::Acquire) <= 2, "no more open than the process may hold");
    for (n, file) in (0_u8..).zip(&files) {
        file.write_all_at(&[n], 0).unwrap();
    }
    for (n, file) in (0_u8..).zip(&files) {
        let mut back = [0_u8; 1];
        file.read_exact_at(&mut back, 0).unwrap();
        assert_eq!(back, [n]);
    }
    drop(files);
    let none = Arc::new(Registry::default());
    let bare = FileManager::over(Arc::new(Scarce(MemoryFileSystem::new(), Arc::clone(&none), 0)), Arc::clone(&none));
    assert_eq!(bare.open(Path::new("/a"), OpenMode::CreateNew).map(|_| ()).unwrap_err().code, Code::Resources);
    assert_eq!(none.open.load(Ordering::Acquire), 0, "its place given back");
    let other = crate::disk::io::not_opened(Path::new("/a"), &std::io::Error::from_raw_os_error(2));
    assert_eq!(other.code, Code::Io, "not found is no want of descriptors");
}

/// Verifies: [DESIGN] RULES.md D56, D162. A tree is renamed and removed
/// in the file system the manager is over, here one in memory, and a
/// renaming is fenced as a removal is. This is a regression test. Both
/// once went to the operating system's file system, whatever was under.
#[test]
fn a_tree_is_renamed_and_removed_in_the_file_system_under() {
    let (fs, _registry) = manager(0);
    fs.create_dir_all(Path::new("/staged")).unwrap();
    drop(fs.open(Path::new("/staged/a"), OpenMode::CreateNew).unwrap());
    fs.rename(Path::new("/staged"), Path::new("/restored")).unwrap();
    assert!(fs.exists(Path::new("/restored/a")).unwrap() && !fs.exists(Path::new("/staged/a")).unwrap());
    fs.remove_tree(Path::new("/restored")).unwrap();
    assert!(!fs.exists(Path::new("/restored/a")).unwrap(), "removed");
    let (closing, closed) = manager(0);
    closing.create_dir_all(Path::new("/kept")).unwrap();
    closed.close_all();
    assert_eq!(closing.rename(Path::new("/kept"), Path::new("/moved")).unwrap_err().code, Code::Api, "fenced");
    assert!(closing.exists(Path::new("/kept")).unwrap(), "not moved");
}

/// Verifies: [DESIGN] RULES.md D591, D3690. Eviction reads each file's key
/// once, before its sort compares any, and orders the files by the keys so
/// read, files with writes not yet synced after those without, ties by id.
/// This is a regression test. The sort once read the keys again at each
/// comparison while other threads stamped their files' uses, so two
/// comparisons could disagree, and the sort panicked.
#[test]
fn eviction_reads_each_key_once_before_it_sorts() {
    let (fs, registry) = manager(0);
    let files: Vec<Box<dyn DiskFile>> = (0..40_u32).map(|n| fs.open(Path::new(&format!("/{n}")), OpenMode::CreateNew).unwrap()).collect();
    let mut handles: Vec<(u64, Arc<Handle>)> = registry.locked().iter().filter_map(|(id, h)| Some((*id, h.upgrade()?))).collect();
    handles.sort_unstable_by_key(|(id, _)| *id);
    let ids = |handles: &[(u64, Arc<Handle>)]| handles.iter().map(|(id, _)| *id).collect::<Vec<u64>>();
    let backward: Vec<u64> = ids(&handles).into_iter().rev().collect();
    // Each read finds the key changed, as another thread's use would leave it.
    let mut reads = 0_u64;
    evicted::in_eviction_order(&mut handles, |_| {
        reads = reads.saturating_add(1);
        (false, 1_000_u64.saturating_sub(reads))
    });
    assert_eq!(reads, 40, "each key read once");
    assert_eq!(ids(&handles), backward, "by the key read of each, the one read later first");
    // Of one last use, the files of odd names have writes not yet synced.
    let unsynced = |h: &Handle| h.path.to_string_lossy().trim_start_matches('/').parse::<u32>().is_ok_and(|n| !n.is_multiple_of(2));
    let mut expected: Vec<(bool, u64)> = handles.iter().map(|(id, h)| (unsynced(h), *id)).collect();
    expected.sort_unstable();
    evicted::in_eviction_order(&mut handles, |h| (unsynced(h), 7));
    assert_eq!(handles.iter().map(|(id, h)| (unsynced(h), *id)).collect::<Vec<_>>(), expected, "synced first, ties by id");
    assert!(expected.first().is_some_and(|e| !e.0) && expected.last().is_some_and(|e| e.0));
    drop(files);
}

/// Verifies: [DESIGN] RULES.md D56, D3690. Threads reading many files past
/// the limit at once all finish, each read stamping its file's use while
/// another thread's eviction sorts the files. This is a regression test.
/// The sort once read each file's stamp again at every comparison, so a
/// use landing in the middle made two comparisons disagree, and the
/// standard library's sort panicked that the order was not total.
#[test]
fn files_used_while_another_evicts_are_sorted_whole() {
    let (fs, registry) = manager(4);
    let files: Arc<Vec<Box<dyn DiskFile>>> =
        Arc::new((0..64_u32).map(|n| fs.open(Path::new(&format!("/{n}")), OpenMode::CreateNew).unwrap()).collect());
    let readers: Vec<std::thread::JoinHandle<()>> = (0..16_usize)
        .map(|t| {
            let files = Arc::clone(&files);
            std::thread::spawn(move || {
                let mut back = [0_u8; 1];
                for n in 0..20_000_usize {
                    let at = t.wrapping_mul(7).wrapping_add(n.wrapping_mul(13)).checked_rem(files.len()).unwrap();
                    assert_eq!(files[at].read_at(&mut back, 0).unwrap(), 0);
                }
            })
        })
        .collect();
    for reader in readers {
        reader.join().unwrap();
    }
    assert!(registry.open.load(Ordering::Acquire) <= 4, "the limit kept");
}
