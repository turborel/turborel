//! \[DESIGN\] A space, the objects of one database's directory in a store
//! (RULES.md D1532, D1534). It is loaded when the directory is locked,
//! from its newest manifest, and claimed. The claim puts the next
//! manifest, the same but for a new epoch, only if no manifest of its
//! number is there. From then on every commit puts the next manifest the
//! same way. An opener that claims a space after this one makes the next
//! put of this one find its number taken, and this one is then fenced.
//! Nothing it puts after is named by a manifest, so the store holds what
//! the newest claimant knows, whatever the earlier one still does. An
//! opener that commits nothing learns it is fenced by looking at the
//! newest manifest's epoch, as its database's fence check does each
//! STORAGE.FENCE_CHECK_MS (RULES.md D3540).
//!
//! The space's directories and files are held in memory as they are
//! made, renamed and removed, and each commit names them all, with each
//! file's tree as of its last sync. A creation or removal is therefore
//! durable from the next commit of any file of the space, which is no
//! later than the sync of its directory the contract asks for.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::file::StoredFile;
use super::journal::Journal;
use super::keys::{self, Origin, version};
use super::manifest::{Kept, Manifest, Mark, Pin};
use super::nodes::tree_of;
use super::{Shared, get, get_if, list, put_new};
use crate::disk::io::{Holding, OpenMode};
use crate::error::{Code, Result, SqlError};
use crate::sync::lock;

mod journaled;

/// The versions given out and those not yet named by a manifest.
#[derive(Default)]
struct Counter {
    next: u64,
    pending: BTreeSet<u64>,
}

/// \[DESIGN\] A space's directories and files as they are now, and what
/// its last commit put.
pub(crate) struct Live {
    /// The manifest of the last commit.
    pub(crate) durable: Arc<Manifest>,
    /// Its files.
    pub(crate) files: BTreeMap<PathBuf, Arc<StoredFile>>,
    /// Its directories.
    pub(crate) dirs: BTreeSet<PathBuf>,
    /// The number the next file made takes.
    pub(crate) next_file: u64,
    /// The copies branched from it.
    pub(crate) pins: Vec<Pin>,
    /// The checkpoints it keeps.
    pub(crate) kept: Vec<Kept>,
    /// The journal its next manifest names, if one acknowledges its
    /// commits (RULES.md D3592).
    pub(crate) mark: Option<Mark>,
}

/// \[DESIGN\] A space, as the module says.
pub(crate) struct Space {
    /// Its directory.
    pub(crate) dir: PathBuf,
    /// Its name in the store.
    pub(crate) name: String,
    /// The epoch of its claim.
    pub(crate) epoch: u32,
    counter: Mutex<Counter>,
    live: Mutex<Live>,
    fenced: Arc<AtomicBool>,
    committing: Mutex<()>,
    /// The journal acknowledging its commits, if one does (RULES.md D3592).
    journal: Mutex<Option<Arc<Journal>>>,
    /// The bytes of its history, counted by each checkpoint's sweep and by
    /// a walk after opening (`history.rs`).
    pub(crate) history: Mutex<super::history::Counted>,
}

/// The error of `what` failing on `path`, for `why`.
pub(crate) fn failed(what: &str, path: &Path, why: &str) -> SqlError {
    SqlError::new(Code::Io, format!("[DESIGN] could not {what} {}: {why}", path.display()))
}

/// The newest manifest of space `name`, if it has one.
///
/// # Errors
///
/// SQLCODE -915 if the store cannot be read, -916 if the manifest is
/// damaged.
pub(crate) fn newest(shared: &Shared, name: &str) -> Result<Option<Manifest>> {
    let names = list(shared, &keys::manifests(name))?;
    let Some(last) = names.iter().filter_map(|n| keys::seq_of(n).map(|s| (s, n))).max() else { return Ok(None) };
    Ok(Some(Manifest::decode(last.1, &get(shared, last.1)?)?))
}

impl Space {
    /// The space of directory `dir`, loaded and claimed, as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read or written, or another
    /// opener claimed it at the same moment; -916 if a manifest is damaged.
    pub(crate) fn claim(shared: &Shared, dir: &Path) -> Result<Space> {
        let name = keys::space_name(dir);
        if get_if(shared, &keys::marked(&name, keys::DROPPING))?.is_some() {
            return Err(failed("open", dir, "RULES.md D1541: it is being removed, which a removal run again finishes"));
        }
        super::restoring::whole(shared, dir, &name)?;
        let found = newest(shared, &name)?.unwrap_or_default();
        let next = found.epoch.checked_add(1).filter(|e| *e <= keys::LAST_EPOCH);
        let epoch = next.ok_or_else(|| failed("claim", dir, "RULES.md D1630: its epochs are spent"))?;
        // Its journal is locked before the claim, so an opener refused it
        // fences no other (RULES.md D3593).
        let held = Space::held_journal(shared, &name, found.journal.as_ref())?;
        let taken = super::journal::take(shared.journal.as_ref(), (&name, dir), found.journal.as_ref(), held)?;
        let claim = Manifest { seq: found.seq.saturating_add(1), epoch, journal: taken.mark.clone(), ..found };
        if !put_new(shared, &keys::manifest(&name, claim.seq), &claim.encode())? {
            return Err(crate::disk::io::locked(dir));
        }
        let mut files = BTreeMap::new();
        for (path, entry) in &claim.files {
            let origin = Arc::new(Origin { space: name.clone(), file: entry.id });
            files.insert(path.clone(), Arc::new(StoredFile::from_entry(origin, entry, tree_of(shared, &entry.leaves)?)));
        }
        let live = Live {
            files,
            dirs: claim.dirs.clone(),
            next_file: claim.next_file,
            pins: claim.pins.clone(),
            kept: claim.kept.clone(),
            mark: claim.journal.clone(),
            durable: Arc::new(claim),
        };
        let space = Space {
            dir: dir.to_path_buf(),
            name,
            epoch,
            counter: Mutex::new(Counter::default()),
            live: Mutex::new(live),
            fenced: Arc::new(AtomicBool::new(false)),
            committing: Mutex::new(()),
            journal: Mutex::new(taken.journal),
            history: Mutex::default(),
        };
        if let Some(journal) = lock(&space.journal)?.as_ref() {
            let fence = (Arc::downgrade(journal), Arc::clone(&space.fenced));
            lock(&shared.journals)?.insert(space.name.clone(), fence);
        }
        space.replayed(shared, taken.replay)?;
        if let Some(id) = taken.discarded {
            lock(&shared.discarded)?.insert(dir.to_path_buf(), id);
        }
        Ok(space)
    }

    /// What it holds now, locked.
    pub(crate) fn live(&self) -> Result<MutexGuard<'_, Live>> {
        lock(&self.live)
    }

    /// A new version for an object of it, held from the sweep until
    /// `release`.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 once its claim has given every version it has, 2^40
    /// (RULES.md D1630).
    pub(crate) fn allocate(&self) -> Result<u64> {
        let mut counter = lock(&self.counter)?;
        let count = counter.next;
        if count > keys::LAST_COUNT {
            return Err(failed("write to", &self.dir, "RULES.md D1630: its claim has no version left"));
        }
        counter.next = count.saturating_add(1);
        let ver = version(self.epoch, count);
        counter.pending.insert(ver);
        Ok(ver)
    }

    /// Lets the sweep have `versions`, now named by a manifest or by none.
    pub(crate) fn release(&self, versions: &[u64]) -> Result<()> {
        let mut counter = lock(&self.counter)?;
        for v in versions {
            counter.pending.remove(v);
        }
        Ok(())
    }

    /// The first version not yet given, and those given and held, for a
    /// sweep. An object of a version at or past the first, or held, may
    /// yet be named.
    pub(crate) fn held(&self) -> Result<(u64, BTreeSet<u64>)> {
        let counter = lock(&self.counter)?;
        Ok((version(self.epoch, counter.next.min(keys::LAST_COUNT)), counter.pending.clone()))
    }

    /// Whether another opener claimed it since.
    pub(crate) fn is_fenced(&self) -> bool {
        self.fenced.load(Ordering::Acquire)
    }

    /// The test of whether it is still its claimant's, for its lock.
    pub(crate) fn holding(&self) -> Holding {
        let fenced = Arc::clone(&self.fenced);
        Arc::new(move || !fenced.load(Ordering::Acquire))
    }

    /// \[DESIGN\] Whether it is still its claimant's, as the module says,
    /// fenced from now on if not (RULES.md D3540). A manifest numbered past
    /// its last commit's is another claimant's if its epoch is another, and
    /// else its own commit's, put and not yet taken as durable. So the
    /// look takes no turn of its commits, and reads a manifest only when
    /// one is there past its own.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read, -916 if the manifest is
    /// damaged.
    pub(crate) fn confirm(&self, shared: &Shared) -> Result<bool> {
        if self.is_fenced() {
            return Ok(false);
        }
        let seen = self.live()?.durable.seq;
        let names = list(shared, &keys::manifests(&self.name))?;
        let newest = names.iter().filter_map(|n| keys::seq_of(n).map(|s| (s, n))).max();
        let Some((_, name)) = newest.filter(|(seq, _)| *seq > seen) else { return Ok(true) };
        if Manifest::decode(name, &get(shared, name)?)?.epoch == self.epoch {
            return Ok(true);
        }
        self.fenced.store(true, Ordering::Release);
        Ok(false)
    }

    /// The refusal of a change once fenced.
    fn fenced_error(&self) -> SqlError {
        let why = "another opener claimed it since, so this one changes it no more";
        SqlError::new(Code::Io, format!("[DESIGN] RULES.md D1534: {} is not changed: {why}", self.dir.display()))
    }

    /// Puts its next manifest, naming every directory and file as of its
    /// last sync, as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is fenced, or the store cannot be written.
    pub(crate) fn commit(&self, shared: &Shared) -> Result<()> {
        self.commit_with(shared, |_, _| ()).map(|_| ())
    }

    /// Commits, changing what it holds by `change` first, given the next
    /// manifest's number, all within one turn of its commits. That number.
    ///
    /// # Errors
    ///
    /// As `commit`.
    fn commit_with(&self, shared: &Shared, change: impl FnOnce(&mut Live, u64)) -> Result<u64> {
        let journal = lock(&self.journal)?.clone();
        self.commit_flushing(shared, journal.as_deref(), change)
    }

    /// `commit_with`, a flush of `journal` too if one is given: each file
    /// changed is settled first and the manifest covers the journal up to
    /// where it ended before (RULES.md D3592).
    fn commit_flushing(&self, shared: &Shared, journal: Option<&Journal>, change: impl FnOnce(&mut Live, u64)) -> Result<u64> {
        let _turn = lock(&self.committing)?;
        if self.is_fenced() {
            return Err(self.fenced_error());
        }
        let flushed = journal.map(|j| self.settle_all(shared, j)).transpose()?;
        {
            let mut live = self.live()?;
            let seq = live.durable.seq.saturating_add(1);
            change(&mut live, seq);
            if let (Some((covered, _)), Some(mark)) = (&flushed, live.mark.as_mut()) {
                mark.covered = *covered;
            }
        }
        let next = self.next_manifest()?;
        if !put_new(shared, &keys::manifest(&self.name, next.seq), &next.encode())? {
            self.fenced.store(true, Ordering::Release);
            return Err(self.fenced_error());
        }
        let seq = next.seq;
        self.live()?.durable = Arc::new(next);
        if let (Some((covered, versions)), Some(journal)) = (flushed, journal) {
            self.release(&versions)?;
            journal.covered(covered)?;
        }
        Ok(seq)
    }

    /// Commits, keeping checkpoint `checkpointed` as of the manifest it
    /// puts, and the others as `versions::retained` says (RULES.md D1537,
    /// D1542). That manifest's number.
    ///
    /// # Errors
    ///
    /// As `commit`.
    pub(crate) fn commit_keeping(&self, shared: &Shared, checkpointed: &super::Checkpointed) -> Result<u64> {
        self.commit_with(shared, |live, seq| {
            live.kept.retain(|k| k.through != checkpointed.through);
            let taken = checkpointed.now;
            live.kept.push(Kept { through: checkpointed.through, start: checkpointed.start, seq, wall: checkpointed.wall, taken });
            super::versions::retained(&mut live.kept, &live.pins, checkpointed);
        })
    }

    /// Commits, pinning `pin`'s checkpoint for its copy (RULES.md D1541).
    ///
    /// # Errors
    ///
    /// As `commit`.
    pub(crate) fn pin(&self, shared: &Shared, pin: Pin) -> Result<()> {
        self.commit_with(shared, |live, _| {
            live.pins.retain(|p| p.copy != pin.copy);
            live.pins.push(pin);
        })
        .map(|_| ())
    }

    /// Commits, the pin of copy `copy` gone.
    ///
    /// # Errors
    ///
    /// As `commit`.
    pub(crate) fn unpin(&self, shared: &Shared, copy: &Path) -> Result<()> {
        self.commit_with(shared, |live, _| live.pins.retain(|p| p.copy != copy)).map(|_| ())
    }

    /// The manifest the next commit puts.
    fn next_manifest(&self) -> Result<Manifest> {
        let (files, durable, dirs, next_file, (pins, kept, journal)) = {
            let live = self.live()?;
            let files: Vec<(PathBuf, Arc<StoredFile>)> = live.files.iter().map(|(p, f)| (p.clone(), Arc::clone(f))).collect();
            let kept = (live.pins.clone(), live.kept.clone(), live.mark.clone());
            (files, Arc::clone(&live.durable), live.dirs.clone(), live.next_file, kept)
        };
        let mut entries = BTreeMap::new();
        for (path, file) in files {
            entries.insert(path, file.entry()?);
        }
        Ok(Manifest { seq: durable.seq.saturating_add(1), epoch: self.epoch, next_file, dirs, files: entries, pins, kept, journal })
    }

    /// Whether `rel` is a directory of it, its own directory included.
    fn is_dir(live: &Live, rel: &Path) -> bool {
        rel.as_os_str().is_empty() || live.dirs.contains(rel)
    }

    /// The file at `rel`, opened as `mode` says, made if new.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be opened so.
    pub(crate) fn open(&self, rel: &Path, mode: OpenMode) -> Result<Arc<StoredFile>> {
        let path = self.dir.join(rel);
        let mut live = self.live()?;
        match (live.files.get(rel).cloned(), mode) {
            (Some(file), OpenMode::ReadWrite | OpenMode::ReadOnly) => Ok(file),
            (Some(_), OpenMode::CreateNew) => Err(failed("create", &path, "it exists")),
            (None, OpenMode::ReadWrite | OpenMode::ReadOnly) => Err(failed("open", &path, "it does not exist")),
            (None, OpenMode::CreateNew) => {
                if live.dirs.contains(rel) || !rel.parent().is_some_and(|p| Self::is_dir(&live, p)) {
                    return Err(failed("create", &path, "its directory does not exist, or a directory is there"));
                }
                let id = live.next_file;
                live.next_file = id.saturating_add(1);
                let file = Arc::new(StoredFile::empty(Arc::new(Origin { space: self.name.clone(), file: id }), id));
                live.files.insert(rel.to_path_buf(), Arc::clone(&file));
                Ok(file)
            }
        }
    }

    /// Removes the file at `rel`, and gives it back.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if no file is there.
    pub(crate) fn remove(&self, rel: &Path) -> Result<Arc<StoredFile>> {
        self.live()?.files.remove(rel).ok_or_else(|| failed("remove", &self.dir.join(rel), "it does not exist"))
    }

    /// Whether a file or directory is at `rel`.
    pub(crate) fn exists(&self, rel: &Path) -> Result<bool> {
        let live = self.live()?;
        Ok(Self::is_dir(&live, rel) || live.files.contains_key(rel))
    }

    /// Makes directory `rel` and those it is in.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if a file is in the way.
    pub(crate) fn create_dir_all(&self, rel: &Path) -> Result<()> {
        let mut live = self.live()?;
        for dir in rel.ancestors().filter(|d| !d.as_os_str().is_empty()) {
            if live.files.contains_key(dir) {
                return Err(failed("create the directory", &self.dir.join(rel), "a file is in the way"));
            }
            live.dirs.insert(dir.to_path_buf());
        }
        Ok(())
    }

    /// The entries of directory `rel`, sorted, as paths.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is no directory.
    pub(crate) fn read_dir(&self, rel: &Path) -> Result<Vec<PathBuf>> {
        let live = self.live()?;
        if !Self::is_dir(&live, rel) {
            return Err(failed("read the directory", &self.dir.join(rel), "it is not a directory"));
        }
        let within = |p: &&PathBuf| p.parent() == Some(rel);
        let entries: BTreeSet<&PathBuf> = live.files.keys().filter(within).chain(live.dirs.iter().filter(within)).collect();
        Ok(entries.into_iter().map(|p| self.dir.join(p)).collect())
    }

    /// Renames file or directory `from` to `to`, both of it.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if nothing is at `from`.
    pub(crate) fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let mut live = self.live()?;
        let moved =
            |p: &Path| p.strip_prefix(from).ok().map(|rest| if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) });
        if let Some(file) = live.files.remove(from) {
            live.files.insert(to.to_path_buf(), file);
            return Ok(());
        }
        if !live.dirs.contains(from) {
            return Err(failed("rename", &self.dir.join(from), "it does not exist"));
        }
        live.files.retain(|p, _| !p.starts_with(to));
        let files: Vec<(PathBuf, Arc<StoredFile>)> =
            live.files.iter().filter(|(p, _)| p.starts_with(from)).map(|(p, f)| (p.clone(), Arc::clone(f))).collect();
        let dirs: Vec<PathBuf> = live.dirs.iter().filter(|p| p.starts_with(from)).cloned().collect();
        for (old, file) in files {
            live.files.remove(&old);
            live.files.extend(moved(&old).map(|new| (new, file)));
        }
        for old in dirs {
            live.dirs.remove(&old);
            live.dirs.extend(moved(&old));
        }
        Ok(())
    }

    /// Removes directory `rel` and all in it, and gives back the files.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is no directory.
    pub(crate) fn remove_tree(&self, rel: &Path) -> Result<Vec<Arc<StoredFile>>> {
        let mut live = self.live()?;
        if !Self::is_dir(&live, rel) {
            return Err(failed("remove", &self.dir.join(rel), "it is not a directory"));
        }
        let gone: Vec<PathBuf> = live.files.keys().filter(|p| p.starts_with(rel)).cloned().collect();
        live.dirs.retain(|p| !p.starts_with(rel));
        Ok(gone.iter().filter_map(|p| live.files.remove(p)).collect())
    }
}

// Unit tests of a claim's versions (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::MemoryTarget;
    use crate::disk::store::{StoreFileSystem, StoreOptions};

    /// A store in memory.
    fn store() -> StoreFileSystem {
        let options = StoreOptions { cache_bytes: 1 << 20, local: Arc::new(crate::disk::memory::MemoryFileSystem::new()), budget: None };
        StoreFileSystem::new(Arc::new(MemoryTarget::new("memory:versions")), options).unwrap()
    }

    /// The space of `/db` in a store in memory, claimed.
    fn claimed() -> Space {
        Space::claim(&store().shared, Path::new("/db")).unwrap()
    }

    /// Verifies: [DESIGN] RULES.md D1534, D1630, a fixed defect. A claim
    /// whose count has given 2^32 - 1 versions gives more, each past the
    /// last and below the next epoch's first. With a count of 32 bits it
    /// refused the 2^32nd with -915, so a store took no write after 256 TiB
    /// in one opening, and this failed without the fix.
    #[test]
    fn a_claim_gives_versions_past_two_to_the_thirty_second() {
        let space = claimed();
        lock(&space.counter).unwrap().next = u32::MAX.into();
        let (a, b) = (space.allocate().unwrap(), space.allocate().unwrap());
        assert!(a < b, "{a:x} {b:x}");
        assert!(b < u64::from(space.epoch + 1) << 40_u32, "within its epoch: {b:x}");
    }

    /// Verifies: [DESIGN] RULES.md D1630. A claim gives its last count,
    /// 2^40 - 1, and refuses the next version with SQLCODE -915. The first
    /// version not yet given, for a sweep, stays within its epoch.
    #[test]
    fn a_claim_refuses_a_version_past_its_last_count() {
        let space = claimed();
        lock(&space.counter).unwrap().next = keys::LAST_COUNT;
        let last = space.allocate().unwrap();
        assert_eq!(last, version(space.epoch, keys::LAST_COUNT));
        assert_eq!(space.allocate().err().map(|e| e.code), Some(Code::Io));
        assert_eq!(space.held().unwrap().0, last, "the sweep keeps it");
    }

    /// Verifies: [DESIGN] RULES.md D3540, D1534. A claimant that commits
    /// nothing finds by its look at the manifests that a newer opener
    /// claimed its space, and is fenced from then on, while one whose own
    /// commit is the newest manifest is still the claimant.
    #[test]
    fn a_look_at_the_manifests_finds_a_newer_claimant() {
        let fs = store();
        let first = Space::claim(&fs.shared, Path::new("/db")).unwrap();
        first.commit(&fs.shared).unwrap();
        assert!(first.confirm(&fs.shared).unwrap(), "its own commit is the newest");
        assert!(!first.is_fenced());
        let _second = Space::claim(&fs.shared, Path::new("/db")).unwrap();
        assert!(!first.confirm(&fs.shared).unwrap(), "a newer claimant");
        assert!(first.is_fenced(), "fenced from then on");
        assert!(!first.holding()(), "its lock says so");
    }

    /// Verifies: [DESIGN] RULES.md D1630. A space whose newest manifest is
    /// of the last epoch, 2^24 - 1, is not claimed again, SQLCODE -915, as
    /// a version holds no epoch past it.
    #[test]
    fn a_space_whose_epochs_are_spent_is_not_claimed() {
        let fs = store();
        let name = keys::space_name(Path::new("/db"));
        let last = Manifest { seq: 1, epoch: keys::LAST_EPOCH, ..Manifest::default() };
        assert!(put_new(&fs.shared, &keys::manifest(&name, 1), &last.encode()).unwrap());
        assert_eq!(Space::claim(&fs.shared, Path::new("/db")).err().map(|e| e.code), Some(Code::Io));
    }
}
