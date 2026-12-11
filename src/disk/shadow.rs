//! \[DESIGN\] Shadow files (RULES.md D30). A shadowed file's writes reach
//! it only a batch at a time, at a commit, so after a crash it holds exactly
//! what the last commit left. `ShadowFileSystem` wraps a `FileSystem`. Each
//! file it opens is shadowed, and each file it makes or removes is made or
//! removed at a commit.
//!
//! What is written goes to a side file beside the file, never to the file
//! itself. The side file is named as the file with `.shadow0` or
//! `.shadow1` added, and is a block file of checksummed blocks
//! (`disk/block.rs`). Each granule of `GRANULE` bytes a write covers has
//! one block of its own there (RULES.md D3490). The first write of a
//! granule appends its block, and every later write goes over it, whatever
//! else that write covers, a cut between too. A granule a write touches in
//! part is read, changed and put whole. The blocks of granules written
//! together lie end to end, so a page written back is one write. Reads see
//! the newest content. They take it from a block with one read and no
//! checksum, as the file's own bytes are read (RULES.md D471). So a side
//! file holds a page once however often and by whatever writes it is
//! written, and is no larger than a framed block for each granule of the
//! largest size the file had since its last commit, besides what closes it.
//! A side file is made at the first block appended to it.
//! Nothing in it needs syncing until its commit, as what is not committed
//! is thrown away.
//!
//! A file goes through these steps.
//!
//! * `ShadowFileSystem::hold` keeps writes in memory until the next seal,
//!   not appended to the side file. What a checkpoint writes with writers
//!   held (`db/checkpoint.rs`) then costs no I/O.
//! * `ShadowFileSystem::seal` makes the side file written to, with what is
//!   held in memory, the batch to commit. Writes go to the other side file
//!   from then on. It writes nothing, so it is quick. A file with nothing to
//!   commit seals nothing, except for a checkpoint's capture
//!   (`seal_capturing`).
//! * `DiskFile::write_captured_at` captures the pages a checkpoint owes, as
//!   they were when it was taken, into the sealed batch after the seal,
//!   while writers go on (RULES.md D590), over the blocks their granules
//!   have there. The captures are newer than what the batch held and older
//!   than anything written since, so a read finds them only where nothing
//!   newer was written.
//! * `commit_sealed` appends to the sealed side file the granules a cut
//!   made stale, the granules held in memory, its limit and its size, and
//!   syncs it. It appends a commit
//!   block and syncs again. It then makes the file if it is not there, cuts
//!   it to the limit, copies every granule of the batch into it, sets its
//!   size and syncs it. Last, it forgets the batch. Writers go on meanwhile,
//!   into the other side file. A crash before the commit block is durable
//!   leaves the file as it was. A crash after it has the copy made again on
//!   opening.
//! * `prepare_sealed` ends the sealed side file as `commit_sealed` would,
//!   synced, then appends a prepared block naming the checkpoint's
//!   position, synced (RULES.md D4040). `commit_sealed` then copies it in,
//!   appending nothing, as the image recorded is its commit, and does so
//!   only once told that image is recorded (`decide`). So a checkpoint
//!   syncs each side file as often as before. A crash after the prepared
//!   block leaves a batch
//!   that is the file's if the image the database opens by is of that
//!   checkpoint or a later one, and is thrown away if not. So the files
//!   and the image a checkpoint records are committed as one.
//! * A file made (`OpenMode::CreateNew`) is made at its first commit, and
//!   synced in its directory. A file removed reads as gone at once, and is
//!   removed at the next commit. Its batch is a removal block and a commit
//!   block, so a crash before leaves it as the last commit did. Directories
//!   are made at once, and never removed.
//! * On opening, a side file ending in a commit block is copied into the
//!   file, or removes it, and so is one ending in a prepared block of a
//!   checkpoint decided. The others are thrown away, among them one with a
//!   block a crash tore as it was written over. Only a sealed side file is
//!   ever committed, and a batch is committed before the next is sealed, so
//!   at most one has a commit block. A file is recovered as it is first
//!   opened. `recover` recovers every file under a directory.
//!
//! A side file's limit is the least size the file had while it was written
//! to. Granules at or past it read as zeros unless written since, so a file
//! cut and grown again reads zeros where it was cut. Each file commits on
//! its own, and two files are not committed together. A file is kept, with
//! what it holds to commit, from its first opening until a commit leaves it
//! nothing to commit and no handle to it is left. So a handle dropped loses
//! no write, and opening the file again gives the same file. A name ending
//! as a side file's is refused.
//!
//! ```text
//! block:  kind u8, then
//!   0 granules: first number u64, content (whole GRANULEs, at least one)
//!   1 size:     size u64
//!   2 commit:   (nothing)
//!   3 limit:    size u64
//!   4 remove:   (nothing)
//!   5 stale:    number u64
//!   6 prepared: position u64
//! ```

mod file;
mod flight;
mod runs;
mod side;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use self::file::{Shadow, ShadowFile};
use self::side::{At, SIDES, base_of, side_path};
use super::io::{DiskFile, FileLock, FileSystem, OpenMode, walk};
use crate::error::{Code, Result, SqlError};
use crate::hash::HashFunction;
use crate::sync::{lock_builtin, write};

/// Bytes of a granule, the unit a write is shadowed in.
pub const GRANULE: usize = 1 << side::GRANULE_BITS;

/// \[DESIGN\] A file system whose files are shadowed (see the module's
/// documentation).
pub struct ShadowFileSystem {
    inner: Arc<dyn FileSystem>,
    /// What a side file made from now on is checksummed with.
    hash: Mutex<Arc<dyn HashFunction>>,
    /// The files known, by path. A file is known from its opening until it
    /// is left with nothing to commit and no handle.
    files: Mutex<HashMap<PathBuf, Arc<Shadow>>>,
    /// Whether writes are held, files opened meanwhile too.
    holding: AtomicBool,
    /// The newest checkpoint whose image is recorded, by the position its
    /// capture holds through, if one is (RULES.md D4040).
    decided: Mutex<Option<u64>>,
    /// The checkpoint the batch sealed is owed to, from its seal until it
    /// is committed (`sealed_for`).
    prepared: Mutex<Option<u64>>,
}

impl ShadowFileSystem {
    /// Shadows the files of `inner`, side files checksummed with `hash`.
    pub fn new(inner: Arc<dyn FileSystem>, hash: Arc<dyn HashFunction>) -> ShadowFileSystem {
        let (decided, prepared) = (Mutex::new(None), Mutex::new(None));
        ShadowFileSystem {
            inner,
            hash: Mutex::new(hash),
            files: Mutex::new(HashMap::new()),
            holding: AtomicBool::new(false),
            decided,
            prepared,
        }
    }

    /// Side files made from now on are checksummed with `hash` (RULES.md
    /// D48); those there are read as they were.
    pub fn set_hash(&self, hash: Arc<dyn HashFunction>) {
        *lock_builtin(&self.hash) = hash;
    }

    /// Where the file at `path` is.
    fn at(&self, path: &Path) -> At {
        let (hash, decided) = (Arc::clone(&lock_builtin(&self.hash)), *lock_builtin(&self.decided));
        At { fs: Arc::clone(&self.inner), path: path.to_path_buf(), hash, decided }
    }

    /// The file at `path` opened as `mode` says, known from now on.
    fn known_as(&self, files: &mut HashMap<PathBuf, Arc<Shadow>>, path: &Path, mode: OpenMode) -> Result<Arc<Shadow>> {
        let shadow = Arc::new(Shadow::open(self.at(path), mode, self.holding.load(Ordering::Acquire))?);
        files.insert(path.to_path_buf(), Arc::clone(&shadow));
        Ok(shadow)
    }

    /// Whether the file at `path` is there, recovered first if it is not
    /// known. A crash between a batch's commit block and the file's making
    /// leaves one that only its side file tells of (RULES.md D4319), which
    /// `exists` does not look for.
    ///
    /// # Errors
    ///
    /// As recovering it fails.
    pub fn recovered(&self, path: &Path) -> Result<bool> {
        if !lock_builtin(&self.files).contains_key(path) {
            side::recover(&self.at(path))?;
        }
        self.exists(path)
    }

    /// The bytes of the side files the files known write to, since they
    /// were last sealed; writes held in memory are not counted.
    pub fn pending_bytes(&self) -> u64 {
        self.known().iter().map(|s| s.pending_bytes()).sum()
    }

    /// The files known.
    fn known(&self) -> Vec<Arc<Shadow>> {
        lock_builtin(&self.files).values().cloned().collect()
    }

    /// Recovers every file under directory `dir` from its side files, as
    /// opening each would (see the module's documentation), except those
    /// known. The directory is then as the last commit left it.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a file or side file cannot be read, written or
    /// removed; -916 if a side file is malformed.
    pub fn recover(&self, dir: &Path) -> Result<()> {
        let files = lock_builtin(&self.files);
        if !self.inner.exists(dir)? {
            return Ok(());
        }
        for path in walk(&*self.inner, dir)? {
            if let Some(base) = base_of(&path).filter(|base| !files.contains_key(base)) {
                side::recover(&self.at(&base))?;
            }
        }
        Ok(())
    }

    /// Holds what every file known writes in memory until it is sealed (see
    /// the module's documentation), and what files opened meanwhile write.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn hold(&self) -> Result<()> {
        self.holding.store(true, Ordering::Release);
        self.known().iter().try_for_each(|s| write(&s.pending).map(|mut p| p.holding = true))
    }

    /// Stops holding writes in memory, for a capture given up. What was
    /// held goes to the side files.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a side file cannot be written.
    pub fn release(&self) -> Result<()> {
        self.holding.store(false, Ordering::Release);
        self.known().iter().try_for_each(|s| s.release())
    }

    /// Seals what every file known has written, for its commit (see the
    /// module's documentation).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a batch sealed before cannot be committed.
    pub fn seal(&self) -> Result<()> {
        self.refuse_undecided()?;
        self.holding.store(false, Ordering::Release);
        self.known().iter().try_for_each(|s| s.seal(false))
    }

    /// Seals as `seal` does, and seals too a file there with nothing
    /// written since its last commit. A checkpoint's capture writes into the
    /// sealed batch after (`DiskFile::write_captured_at`, RULES.md D590).
    ///
    /// # Errors
    ///
    /// As `seal`.
    pub fn seal_capturing(&self) -> Result<()> {
        self.refuse_undecided()?;
        self.holding.store(false, Ordering::Release);
        self.known().iter().try_for_each(|s| s.seal(true))
    }

    /// Commits the batch every file known sealed, each at once; then
    /// forgets the files left with nothing to commit and no handle.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a side file or a file cannot be written or synced. A
    /// file whose commit block was made durable is then committed when
    /// opened, and one whose was not by the next commit. SQLCODE -915 too
    /// if the batch was prepared for a checkpoint whose image is not known
    /// recorded (`decide`).
    pub fn commit_sealed(&self) -> Result<()> {
        self.refuse_undecided()?;
        self.known().iter().try_for_each(|s| s.commit_sealed())?;
        *lock_builtin(&self.prepared) = None;
        lock_builtin(&self.files).retain(|_, s| Arc::strong_count(s) > 1 || !s.clean());
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D4040) Prepares the batch every file known
    /// sealed for the checkpoint whose capture holds through `through`.
    /// Each side file is ended whole and synced, and says so. After a crash
    /// each batch is then the file's only if that checkpoint's image was
    /// recorded, as the database's next opening tells (`decide`). The batch
    /// is committed, by `commit_sealed`, only once it is told so.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a side file cannot be written or synced. Then no
    /// file's batch is the file's until it is committed.
    pub fn prepare_sealed(&self, through: u64) -> Result<()> {
        self.known().iter().try_for_each(|s| s.prepare_sealed(through))
    }

    /// \[DESIGN\] (RULES.md D4040) Tells it the batch just sealed is owed to
    /// the checkpoint whose capture holds through `through`. It is then
    /// committed, and sealed over, only once that checkpoint's image is
    /// recorded (`decide`). A checkpoint failing before then leaves it
    /// waiting for the database to be opened again.
    pub fn sealed_for(&self, through: u64) {
        *lock_builtin(&self.prepared) = Some(through);
    }

    /// \[DESIGN\] (RULES.md D4040) Tells it the image of the checkpoint
    /// whose capture holds through `through` is recorded, as the newest.
    /// A file opened from now on is recovered from a side file prepared for
    /// that checkpoint or an earlier one, and a batch so prepared may be
    /// committed.
    pub fn decide(&self, through: u64) {
        let mut decided = lock_builtin(&self.decided);
        *decided = Some(decided.map_or(through, |d| d.max(through)));
    }

    /// Refuses to seal or commit while the batch sealed is owed to a
    /// checkpoint whose image is not known recorded. Committing it could
    /// leave the files past the image a crash then opens them by.
    fn refuse_undecided(&self) -> Result<()> {
        let prepared = *lock_builtin(&self.prepared);
        match prepared {
            Some(through) if lock_builtin(&self.decided).is_none_or(|d| d < through) => Err(SqlError::new(
                Code::Io,
                "[DESIGN] RULES.md D4040: a checkpoint's batch was sealed and its image not recorded, so it waits for the database to be opened again",
            )),
            _ => Ok(()),
        }
    }

    /// Seals and commits what every file known has written.
    ///
    /// # Errors
    ///
    /// As `seal` and `commit_sealed`.
    pub fn commit(&self) -> Result<()> {
        self.seal()?;
        self.commit_sealed()
    }
}

/// \[DESIGN\] Whether the file at `path` is named as a side file of shadow
/// files, its name ending `.shadow0` or `.shadow1`, in either case.
pub fn is_side_file(path: &Path) -> bool {
    base_of(path).is_some()
}

/// Refuses `path` if its name ends as a side file's.
fn refuse_side(path: &Path) -> Result<()> {
    match base_of(path) {
        Some(_) => Err(SqlError::new(
            Code::Api,
            format!("[DESIGN] RULES.md D30: {} is named as a side file of shadow files ({})", path.display(), SIDES.join(", ")),
        )),
        None => Ok(()),
    }
}

/// Refuses a change to the tree `tree` while `files` keeps a file in it,
/// whose writes and side files a commit still reaches by its path.
fn refuse_kept(files: &HashMap<PathBuf, Arc<Shadow>>, tree: &Path) -> Result<()> {
    match files.keys().find(|kept| kept.starts_with(tree)) {
        Some(kept) => Err(SqlError::new(
            Code::Api,
            format!("[DESIGN] RULES.md D30: {} holds the shadowed file {}, so it is not moved or removed", tree.display(), kept.display()),
        )),
        None => Ok(()),
    }
}

impl FileSystem for ShadowFileSystem {
    fn open(&self, path: &Path, mode: OpenMode) -> Result<Box<dyn DiskFile>> {
        refuse_side(path)?;
        let mut files = lock_builtin(&self.files);
        if let Some(shadow) = files.get(path) {
            shadow.reopen(mode)?;
            return Ok(Box::new(ShadowFile(Arc::clone(shadow))));
        }
        Ok(Box::new(ShadowFile(self.known_as(&mut files, path, mode)?)))
    }
    /// Removed at the next commit. It is removed at once, with its side
    /// files, if no commit made it and no batch sealed will.
    fn remove(&self, path: &Path) -> Result<()> {
        refuse_side(path)?;
        let mut files = lock_builtin(&self.files);
        let shadow = match files.get(path) {
            Some(shadow) => Arc::clone(shadow),
            None => self.known_as(&mut files, path, OpenMode::ReadWrite)?,
        };
        if !shadow.remove()? {
            files.remove(path);
            for which in 0..SIDES.len() {
                let side = side_path(path, which);
                if self.inner.exists(&side)? {
                    self.inner.discard(&side);
                }
            }
        }
        Ok(())
    }
    fn exists(&self, path: &Path) -> Result<bool> {
        match lock_builtin(&self.files).get(path) {
            Some(shadow) => Ok(!shadow.removed()),
            None => self.inner.exists(path),
        }
    }
    fn lock(&self, path: &Path) -> Result<FileLock> {
        self.inner.lock(path)
    }
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.inner.create_dir_all(path)
    }
    /// The files there as written. Those made and not yet committed are
    /// listed, and those removed and not yet committed are not. Side files
    /// are not listed.
    fn read_dir(&self, path: &Path) -> Result<Vec<PathBuf>> {
        let files = lock_builtin(&self.files);
        let there = self.inner.read_dir(path)?.into_iter().filter(|p| base_of(p).is_none());
        let mut found: Vec<PathBuf> = there.filter(|p| files.get(p).is_none_or(|s| !s.removed())).collect();
        found.extend(files.iter().filter(|(p, s)| p.parent() == Some(path) && !s.removed()).map(|(p, _)| p.clone()));
        found.sort();
        found.dedup();
        Ok(found)
    }
    fn sync_dir(&self, path: &Path) -> Result<()> {
        self.inner.sync_dir(path)
    }
    /// Refused while either tree holds a file it keeps, as a commit still
    /// writes it at its path. Otherwise it is the inner file system's.
    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let files = lock_builtin(&self.files);
        refuse_kept(&files, from)?;
        refuse_kept(&files, to)?;
        self.inner.rename(from, to)
    }
    /// Refused while the tree holds a file it keeps, as `rename` is.
    fn remove_tree(&self, path: &Path) -> Result<()> {
        refuse_kept(&lock_builtin(&self.files), path)?;
        self.inner.remove_tree(path)
    }
}

// Unit tests that reads see writes, a commit makes them the file's, a
// crash before a commit loses them and after one keeps them, and files are
// made and removed at commits (RULES.md R-TEST-1, R-TEST-2, R-TEST-7).
#[cfg(test)]
mod tests;
