//! \[DESIGN\] A space, the objects of one database's directory in a store
//! (RULES.md D1532, D1534). It is loaded when the directory is locked,
//! from its newest manifest, and claimed. The claim puts the next
//! manifest, the same but for a new epoch, only if no manifest of its
//! number is there. From then on every commit puts the next manifest the
//! same way. An opener that claims a space after this one makes the next
//! put of this one find its number taken, and this one is then fenced.
//! Nothing it puts after is named by a manifest, so the store holds what
//! the newest claimant knows, whatever the earlier one still does.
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
use super::frame::{Framed, unframe};
use super::keys::{self, Kind, Origin, version};
use super::manifest::{Kept, Leaves, Manifest, Pin};
use super::tree::decode_refs;
use super::{Shared, get, get_if, list, put_new};
use crate::disk::io::{Holding, OpenMode};
use crate::error::{Code, Result, SqlError};
use crate::sync::lock;

/// The versions given out and those not yet named by a manifest.
#[derive(Default)]
struct Counter {
    next: u32,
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
    /// The bytes of its history, counted as checkpoints are kept
    /// (`history.rs`).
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

/// The leaves `leaves` names, its root fetched if it has one.
pub(crate) fn leaves_of(shared: &Shared, leaves: &Leaves) -> Result<super::tree::Refs> {
    match leaves {
        Leaves::Inline(refs) => Ok(refs.clone()),
        Leaves::Rooted(root) => {
            let name = root.key(Kind::Root, 0);
            decode_refs(unframe(Framed::Root, &name, &get(shared, &name)?)?)
        }
    }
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
        let found = newest(shared, &name)?.unwrap_or_default();
        let epoch = found.epoch.checked_add(1).ok_or_else(|| failed("claim", dir, "its epochs are spent"))?;
        let claim = Manifest { seq: found.seq.saturating_add(1), epoch, ..found };
        if !put_new(shared, &keys::manifest(&name, claim.seq), &claim.encode())? {
            return Err(crate::disk::io::locked(dir));
        }
        let mut files = BTreeMap::new();
        for (path, entry) in &claim.files {
            let origin = Arc::new(Origin { space: name.clone(), file: entry.id });
            files.insert(path.clone(), Arc::new(StoredFile::from_entry(origin, entry, leaves_of(shared, &entry.leaves)?)));
        }
        let live = Live {
            files,
            dirs: claim.dirs.clone(),
            next_file: claim.next_file,
            pins: claim.pins.clone(),
            kept: claim.kept.clone(),
            durable: Arc::new(claim),
        };
        Ok(Space {
            dir: dir.to_path_buf(),
            name,
            epoch,
            counter: Mutex::new(Counter::default()),
            live: Mutex::new(live),
            fenced: Arc::new(AtomicBool::new(false)),
            committing: Mutex::new(()),
            history: Mutex::default(),
        })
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
    /// SQLCODE -915 once its claim has given every version it has.
    pub(crate) fn allocate(&self) -> Result<u64> {
        let mut counter = lock(&self.counter)?;
        let count = counter.next;
        counter.next = count.checked_add(1).ok_or_else(|| failed("write to", &self.dir, "its claim has no version left"))?;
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
        Ok((version(self.epoch, counter.next), counter.pending.clone()))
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
        let _turn = lock(&self.committing)?;
        if self.is_fenced() {
            return Err(self.fenced_error());
        }
        {
            let mut live = self.live()?;
            let seq = live.durable.seq.saturating_add(1);
            change(&mut live, seq);
        }
        let next = self.next_manifest()?;
        if !put_new(shared, &keys::manifest(&self.name, next.seq), &next.encode())? {
            self.fenced.store(true, Ordering::Release);
            return Err(self.fenced_error());
        }
        let seq = next.seq;
        self.live()?.durable = Arc::new(next);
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
        let (files, durable, dirs, next_file, pins, kept) = {
            let live = self.live()?;
            let files: Vec<(PathBuf, Arc<StoredFile>)> = live.files.iter().map(|(p, f)| (p.clone(), Arc::clone(f))).collect();
            (files, Arc::clone(&live.durable), live.dirs.clone(), live.next_file, live.pins.clone(), live.kept.clone())
        };
        let mut entries = BTreeMap::new();
        for (path, file) in files {
            entries.insert(path, file.entry()?);
        }
        Ok(Manifest { seq: durable.seq.saturating_add(1), epoch: self.epoch, next_file, dirs, files: entries, pins, kept })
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
