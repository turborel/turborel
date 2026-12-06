//! \[DESIGN\] The bytes a database's files hold on disk (RULES.md D1480).
//! STORAGE.MAX_BYTES is judged against this count (`room.rs`), and a
//! program reads it by `Database::bytes_on_disk`.
//!
//! As the database opens, once it holds its directory's lock, every file
//! under the directory is found by one walk of the file system the
//! database was given, and its length counted. That is the count after a
//! crash or a clean close alike, as it is the files as they are. From then
//! on each file the manager opens keeps its length in a cell the count
//! shares, and a write past its end, a change of its size, its removal or
//! a rename over it moves the count by what moved. So no statement walks
//! the directory, and reading the count is one load.
//!
//! A file's bytes are its length, as the system reports it. The data file,
//! its side files, the catalog, the log, the undo store, the loads'
//! segments, the spill files, a state transfer staged in `transfer/`, the
//! plug-ins' directories and the directory's lock are all counted, as all
//! are in the directory. A backup's target and the archive's are not, as
//! they are elsewhere. A file written there by another file system than
//! the database's, as a state transfer of pages writes its staged files,
//! is counted as the database next opens, unless that file system tells
//! the count as it writes, as a state transfer's staging does
//! (`room/staged.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use super::{FileKind, Handle, Registry};
use crate::disk::io::{DiskFile, FileSystem, OpenMode};
use crate::error::Result;

/// How many parts of the count are kept apart, the side files, the
/// catalog and a state transfer's staged files (`Part::at`).
const PARTS_KEPT: usize = 3;

/// The parts of the count kept apart, as the room a checkpoint needs is
/// derived from them (`room.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// The side files of the data file and of plug-ins' shadowed files.
    Shadow,
    /// The catalog's files.
    Catalog,
    /// A state transfer's staged files, which an install copies into place
    /// (`room/scratch.rs`).
    Transfer,
    /// Every other file.
    Other,
}

impl Part {
    /// The part of the file at `path`.
    fn of(path: &Path) -> Part {
        match FileKind::of(path) {
            FileKind::Shadow => Part::Shadow,
            FileKind::Catalog => Part::Catalog,
            FileKind::Transfer => Part::Transfer,
            FileKind::Data
            | FileKind::Log
            | FileKind::Undo
            | FileKind::Groups
            | FileKind::Spill
            | FileKind::Opened
            | FileKind::Remade
            | FileKind::Plugin
            | FileKind::Server
            | FileKind::Other => Part::Other,
        }
    }

    /// Its place among the totals kept apart, if it has one.
    fn at(self) -> Option<usize> {
        match self {
            Part::Shadow => Some(0),
            Part::Catalog => Some(1),
            Part::Transfer => Some(2),
            Part::Other => None,
        }
    }
}

/// \[DESIGN\] A file's length as the count holds it, shared by every
/// handle of the file.
pub(super) struct Cell {
    bytes: AtomicU64,
    part: Part,
    /// Whether it is still counted. A file removed while a handle of it is
    /// open moves the count no more.
    live: AtomicBool,
}

impl Cell {
    /// The file's length as the count holds it.
    pub(super) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Acquire)
    }
}

/// \[DESIGN\] What the count is of: the file system the database was given,
/// and its directory, once it opens.
type Root = (Arc<dyn FileSystem>, PathBuf);

/// \[DESIGN\] The count of the bytes a database's files hold.
#[derive(Default)]
pub(super) struct Meter {
    root: RwLock<Option<Root>>,
    cells: Mutex<HashMap<PathBuf, Arc<Cell>>>,
    total: AtomicU64,
    /// The bytes of the parts kept apart, by `Part::at`.
    parts: [AtomicU64; PARTS_KEPT],
}

impl Meter {
    fn cells(&self) -> MutexGuard<'_, HashMap<PathBuf, Arc<Cell>>> {
        // A cell is added or removed whole, so a poisoned map is whole.
        self.cells.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `path` is in the counted directory.
    fn counts(&self, path: &Path) -> bool {
        self.root.read().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|(_, dir)| path.starts_with(dir))
    }

    /// Adds `n` bytes of `part` to the count.
    fn add(&self, part: Part, n: u64) {
        self.total.fetch_add(n, Ordering::AcqRel);
        if let Some(kept) = part.at().and_then(|at| self.parts.get(at)) {
            kept.fetch_add(n, Ordering::AcqRel);
        }
    }

    /// Takes `n` bytes of `part` from the count, never below none.
    fn take(&self, part: Part, n: u64) {
        lessen(&self.total, n);
        if let Some(kept) = part.at().and_then(|at| self.parts.get(at)) {
            lessen(kept, n);
        }
    }

    /// Counts `cell`'s file as `to` bytes long, from the length it held.
    fn moved(&self, cell: &Cell, was: u64, to: u64) {
        if !cell.live.load(Ordering::Acquire) {
            return;
        }
        if to > was {
            self.add(cell.part, to.saturating_sub(was));
        } else {
            self.take(cell.part, was.saturating_sub(to));
        }
    }

    /// Stops counting `cell`'s file.
    fn dropped(&self, cell: &Cell) {
        let was_live = cell.live.swap(false, Ordering::AcqRel);
        if was_live {
            self.take(cell.part, cell.bytes.load(Ordering::Acquire));
        }
    }

    /// The cell of the file at `path`, opened as `mode` and now `file`, if
    /// it is in the counted directory. A file made has none of its bytes
    /// counted yet. One opened that the count does not hold, as a file
    /// another file system wrote, is counted at its length now.
    pub(super) fn cell(&self, path: &Path, mode: OpenMode, file: &dyn DiskFile) -> Option<Arc<Cell>> {
        if !self.counts(path) {
            return None;
        }
        let mut cells = self.cells();
        // A file made anew is not the one a stale cell counted.
        let stale = (mode == OpenMode::CreateNew).then(|| cells.remove(path)).flatten();
        if let Some(stale) = stale {
            self.dropped(&stale);
        }
        let found = cells.entry(path.to_path_buf()).or_insert_with(|| {
            let bytes = if mode == OpenMode::CreateNew { 0 } else { file.size().unwrap_or(0) };
            let part = Part::of(path);
            self.add(part, bytes);
            Arc::new(Cell { bytes: AtomicU64::new(bytes), part, live: AtomicBool::new(true) })
        });
        Some(Arc::clone(found))
    }

    /// The length the count holds of the file at `path`, none if it holds
    /// none.
    pub(super) fn length_of(&self, path: &Path) -> u64 {
        self.cells().get(path).map_or(0, |cell| cell.bytes())
    }

    /// Counts the file at `path`, if it is in the counted directory, as
    /// `bytes` long, written by no handle of the manager's but through a
    /// file system that tells the count (`room/staged.rs`).
    pub(super) fn outside(&self, path: &Path, bytes: u64) {
        if !self.counts(path) {
            return;
        }
        let cell = {
            let mut cells = self.cells();
            let made = || Arc::new(Cell { bytes: AtomicU64::new(0), part: Part::of(path), live: AtomicBool::new(true) });
            Arc::clone(cells.entry(path.to_path_buf()).or_insert_with(made))
        };
        self.moved(&cell, cell.bytes.swap(bytes, Ordering::AcqRel), bytes);
    }

    /// Stops counting the file at `path`, removed, and every file under it,
    /// of a directory removed whole.
    pub(super) fn removed(&self, path: &Path) {
        let mut cells = self.cells();
        let gone: Vec<PathBuf> = cells.keys().filter(|p| p.starts_with(path)).cloned().collect();
        for cell in gone.iter().filter_map(|p| cells.remove(p)) {
            self.dropped(&cell);
        }
    }

    /// Counts the files under `from` under `to`, renamed, in place of
    /// those `to` held.
    pub(super) fn renamed(&self, from: &Path, to: &Path) {
        if from == to {
            return;
        }
        let mut cells = self.cells();
        let over: Vec<PathBuf> = cells.keys().filter(|p| p.starts_with(to)).cloned().collect();
        for cell in over.iter().filter_map(|p| cells.remove(p)) {
            self.dropped(&cell);
        }
        let moving: Vec<(PathBuf, PathBuf)> = cells
            .keys()
            .filter_map(|p| {
                p.strip_prefix(from)
                    .ok()
                    .map(|rest| (p.clone(), if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) }))
            })
            .collect();
        for (was, at) in moving {
            let Some(cell) = cells.remove(&was) else { continue };
            if self.counts(&at) {
                cells.insert(at, cell);
            } else {
                self.dropped(&cell);
            }
        }
    }

    /// Counts afresh every file under the directory it counts, by one
    /// walk, and keeps them as what is counted from now on. A file a handle
    /// holds open keeps its cell, at the length found, so its writes go on
    /// moving the count. A directory not there yet holds nothing, and a file
    /// that cannot be opened is counted at none.
    fn walk(&self) {
        let Some((fs, dir)) = self.root.read().unwrap_or_else(PoisonError::into_inner).clone() else { return };
        let found = files_under(&*fs, dir);
        let mut cells = self.cells();
        let mut was = std::mem::take(&mut *cells);
        self.total.store(0, Ordering::Release);
        for part in &self.parts {
            part.store(0, Ordering::Release);
        }
        for (path, bytes) in found {
            let part = Part::of(&path);
            let cell = was.remove(&path).unwrap_or_else(|| Arc::new(Cell { bytes: AtomicU64::new(0), part, live: AtomicBool::new(true) }));
            cell.bytes.store(bytes, Ordering::Release);
            cell.live.store(true, Ordering::Release);
            self.add(part, bytes);
            cells.insert(path, cell);
        }
        // What the walk did not find is gone.
        for cell in was.values() {
            cell.live.store(false, Ordering::Release);
        }
    }

    /// The bytes counted.
    pub(super) fn total(&self) -> u64 {
        self.total.load(Ordering::Acquire)
    }

    /// The bytes counted of `part`.
    pub(super) fn of(&self, part: Part) -> u64 {
        part.at().and_then(|at| self.parts.get(at)).map_or(0, |kept| kept.load(Ordering::Acquire))
    }

    /// Whether it counts a directory, as it does once its database opened
    /// from one.
    pub(super) fn rooted(&self) -> bool {
        self.root.read().unwrap_or_else(PoisonError::into_inner).is_some()
    }
}

/// Every file under `dir` of `fs`, with its length, by one walk. A
/// directory is what reads as one, and anything else is a file.
fn files_under(fs: &dyn FileSystem, dir: PathBuf) -> Vec<(PathBuf, u64)> {
    let (mut dirs, mut found) = (vec![dir], Vec::new());
    while let Some(at) = dirs.pop() {
        let Ok(entries) = fs.read_dir(&at) else { continue };
        for entry in entries {
            if fs.read_dir(&entry).is_ok() {
                dirs.push(entry);
            } else {
                let bytes = fs.open(&entry, OpenMode::ReadOnly).and_then(|f| f.size()).unwrap_or(0);
                found.push((entry, bytes));
            }
        }
    }
    found
}

/// Takes `n` from `count`, never below none.
fn lessen(count: &AtomicU64, n: u64) {
    let mut now = count.load(Ordering::Acquire);
    loop {
        let swapped = count.compare_exchange_weak(now, now.saturating_sub(n), Ordering::AcqRel, Ordering::Acquire);
        match swapped {
            Ok(_) => return,
            Err(seen) => now = seen,
        }
    }
}

/// How a write or a change of size moved a file's end.
pub(super) enum Moved {
    /// A write reached this offset, so the file is at least this long.
    Reached(u64),
    /// Its size was set to this.
    Sized(u64),
}

impl Handle {
    /// Counts `done`, the outcome of a write or change of size of `file`
    /// that moved its end as `moved` says, and returns it. One that failed
    /// may have moved it in part, so its length is asked of the file.
    pub(super) fn counted(&self, file: &dyn DiskFile, done: Result<()>, moved: &Moved) -> Result<()> {
        let Some(cell) = &self.cell else { return done };
        let meter = &self.registry.meter;
        let to = if done.is_ok() {
            match moved {
                Moved::Reached(end) => {
                    let was = cell.bytes.fetch_max(*end, Ordering::AcqRel);
                    meter.moved(cell, was, was.max(*end));
                    return done;
                }
                Moved::Sized(size) => Some(*size),
            }
        } else {
            file.size().ok()
        };
        if let Some(size) = to {
            meter.moved(cell, cell.bytes.swap(size, Ordering::AcqRel), size);
        }
        done
    }
}

impl Registry {
    /// \[DESIGN\] The bytes its database's files hold on disk now (RULES.md
    /// D1480), as `files/meter.rs` counts them. It is none of a database
    /// opened from no directory.
    pub fn bytes_on_disk(&self) -> u64 {
        self.meter.total()
    }

    /// \[EXTENSION\] The bytes its files hold, the count STORAGE.MAX_BYTES
    /// admits a change against, once it counts a directory (RULES.md D1480,
    /// D1487). None of a database opened from no directory, which holds no
    /// file.
    pub(crate) fn counted_on_disk(&self) -> Option<u64> {
        self.meter.rooted().then(|| self.meter.total())
    }

    /// \[DESIGN\] Counts the files of the directory `dir` of `fs`, the file
    /// system the database was given, from now on (RULES.md D1480). They
    /// are counted once the database holds the directory's lock
    /// (`count_files`).
    pub(crate) fn count_in(&self, fs: &Arc<dyn FileSystem>, dir: &Path) {
        *self.meter.root.write().unwrap_or_else(PoisonError::into_inner) = Some((Arc::clone(fs), dir.to_path_buf()));
    }

    /// \[DESIGN\] Counts afresh every file of the directory it counts, by
    /// one walk, as its database opens there, or opens there again in
    /// place, with the directory's lock held (RULES.md D1480). From then on
    /// the count follows what its file manager changes.
    pub(crate) fn count_files(&self) {
        self.meter.walk();
    }
}

// Unit tests of the count kept as files are written, cut, removed and
// renamed, and found again by a walk (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
