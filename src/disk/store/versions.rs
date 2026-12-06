//! \[DESIGN\] The versions a store keeps of a database's files (RULES.md
//! D1537 to D1542). Each checkpoint is written as an immutable object
//! naming the manifest of the files as they stood once it was recorded,
//! and its image. A file's chunks, leaves and roots never change, so that
//! manifest reads every page as the checkpoint left it, the page version
//! the checkpoint's log position names. A checkpoint is kept while it is
//! the newest, while it is younger than STORAGE.RETAIN_SECONDS, or while a
//! copy branched from it.
//!
//! A copy is a space whose first manifest names the files of a kept
//! checkpoint of its parent, the log aside, so it shares every object of
//! theirs and writes only its own (RULES.md D1540). Its descriptor names
//! the parent, the checkpoint, the branch point and the object of the
//! parent's records it is recovered with. The parent's manifest pins the
//! checkpoint for it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::collect::sweep;
use super::keys::{self, DESCRIPTOR, SETTLED};
use super::manifest::{CheckpointObject, Descriptor, Kept, Manifest, Pin};
use super::space::{Space, failed, newest};
use super::{StoreFileSystem, get, get_if, list, put_new, space_of};
use crate::backup::target::BackupTarget;
use crate::disk::io::DiskFile;
use crate::error::Result;
use crate::log::{Lsn, StreamPositions};
use crate::sync::lock;

/// \[DESIGN\] A checkpoint recorded, as the database tells it.
#[derive(Debug, Clone)]
pub struct Checkpointed {
    /// The log position it holds every change of the database's own log
    /// before.
    pub through: u64,
    /// Where recovery from it reads that log from.
    pub start: u64,
    /// The other log streams, as its image names them (RULES.md D1643).
    pub streams: Vec<StreamPositions>,
    /// The wall time of its last commit, in microseconds from 1970.
    pub wall: i64,
    /// The highest transaction id it had given.
    pub highest_id: u64,
    /// The highest commit timestamp it had given (RULES.md D1644).
    pub highest_timestamp: u64,
    /// Its image (`db/image.rs`).
    pub image: Vec<u8>,
    /// How long a checkpoint is kept, in microseconds (STORAGE.RETAIN_SECONDS).
    pub retain: i64,
    /// The wall time now.
    pub now: i64,
}

/// \[DESIGN\] A copy to make of a database (RULES.md D1539).
#[derive(Debug, Clone)]
pub struct Branch {
    /// The copy's directory.
    pub to: PathBuf,
    /// What it branched from.
    pub descriptor: Descriptor,
}

/// \[DESIGN\] What a copy is of, and whether it was opened once whole.
#[derive(Debug, Clone)]
pub struct CopyOf {
    /// What it branched from.
    pub descriptor: Descriptor,
    /// Whether its first opening finished.
    pub settled: bool,
}

/// \[DESIGN\] A checkpoint a store keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptCheckpoint {
    /// The log position it holds every change before.
    pub through: u64,
    /// Where recovery from it reads the log from.
    pub start: u64,
    /// The wall time of its last commit.
    pub wall: i64,
    /// \[EXTENSION\] The manifest naming the files as it left them, which
    /// a compute node reads the files as of (RULES.md D3107).
    pub manifest: u64,
    /// \[EXTENSION\] The wall time it was taken, which its keep is counted
    /// from, in microseconds from 1970 (RULES.md D3734).
    pub taken: i64,
}

/// \[DESIGN\] A file system that keeps versions of a database's files, an
/// extension point (RULES.md D1537, R-SAFE-3), a capability a file system
/// may offer (`FileSystem::versions`). `StoreFileSystem` is the built-in
/// one. Paths name the database's directory. Its contract follows.
/// * `checkpointed` returns once the checkpoint is an object of its own,
///   kept as the module says.
/// * `branch` leaves a copy whole or, if it fails or is cut short, none
///   but a pin `drop_copy` removes.
/// * A copy never writes an object of its parent, and its parent's later
///   writes never reach it.
/// * Every failure is an error, never a panic.
pub trait Versions: Send + Sync {
    /// Records `checkpointed` as an object, keeps the checkpoints as the
    /// module says, sweeps what nothing names, and gives the first log
    /// position a kept checkpoint still needs.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be written.
    fn checkpointed(&self, dir: &Path, checkpointed: &Checkpointed) -> Result<Option<u64>>;
    /// The checkpoints kept, oldest first, each with an object.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read.
    fn checkpoints(&self, dir: &Path) -> Result<Vec<KeptCheckpoint>>;
    /// The store its objects are in, where a branch's records go.
    fn store(&self) -> Arc<dyn BackupTarget>;
    /// The name a copy at `to` keeps the parent's records under.
    fn branch_log(&self, to: &Path) -> String;
    /// Makes a copy of `dir` as `branch` says, its records' object put
    /// already.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the checkpoint is not kept or something is at the
    /// copy's directory; -915 if the store cannot be written.
    fn branch(&self, dir: &Path, branch: &Branch) -> Result<()>;
    /// What `dir` is a copy of, if it is one.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read, -916 if the descriptor is
    /// damaged.
    fn copy_of(&self, dir: &Path) -> Result<Option<CopyOf>>;
    /// Puts copy `dir`, not settled, back as it was made, if a first
    /// opening was cut short, before it is opened again.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be written.
    fn unsettle(&self, dir: &Path) -> Result<()>;
    /// Marks copy `dir` settled.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be written.
    fn settle(&self, dir: &Path) -> Result<()>;
    /// The copies branched from `dir`, each with its checkpoint.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `dir` is not open.
    fn copies(&self, dir: &Path) -> Result<Vec<(PathBuf, u64)>>;
    /// Drops copy `copy` of `dir`, every object of its own and its pin.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is no copy of `dir`, has copies of its own, or is
    /// open here; -915 if the store cannot be written.
    fn drop_copy(&self, dir: &Path, copy: &Path) -> Result<()>;
    /// File `path` of `dir` as it stood at kept checkpoint `through`, to
    /// read.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the checkpoint is not kept or the file was not
    /// there; -915 if the store cannot be read.
    fn open_as_of(&self, dir: &Path, through: u64, path: &Path) -> Result<Box<dyn DiskFile>>;
    /// The bytes the store keeps of `dir`'s history, its checkpoints kept
    /// but the newest and the page versions only they read (RULES.md
    /// D2532), as last counted. It never walks the store (D2533). The
    /// default keeps no versions' bytes apart.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `dir` is not open.
    fn history(&self, _dir: &Path) -> Result<super::HistoryCount> {
        Ok(super::HistoryCount::NoStore)
    }
    /// Walks `dir` and counts the bytes of its history, unless they are
    /// counted, as a database's job does once after it opens (RULES.md
    /// D2533). The default counts nothing.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read; -916 if a manifest or leaf
    /// read is damaged.
    fn count_history(&self, _dir: &Path) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] The bytes of `dir`'s files as its last manifest names
    /// them, each file's size, its current bytes, as a cluster's view of its
    /// ranges shows them (RULES.md D3735). It never walks the store. None
    /// if `dir` is not open, as the default has.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the manifest cannot be read.
    fn file_bytes(&self, _dir: &Path) -> Result<Option<u64>> {
        Ok(None)
    }
    /// \[EXTENSION\] What the store's file system counted of its work, as
    /// INFORMATION_SCHEMA.SERVER shows it (RULES.md D3542). The default
    /// counted nothing.
    fn counts(&self) -> super::StoreCounts {
        super::StoreCounts::default()
    }
    /// \[DESIGN\] Whether `dir`'s space is still this opener's claim, by a
    /// look at its newest manifest, fenced from then on if not, as a
    /// database's fence check asks each STORAGE.FENCE_CHECK_MS (RULES.md
    /// D3540). A space it holds no claim of is no claim lost. The default
    /// holds every claim.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read; -916 if the manifest is
    /// damaged.
    fn confirm_claim(&self, _dir: &Path) -> Result<bool> {
        Ok(true)
    }
    /// \[EXTENSION\] Whether a local journal acknowledges the commits of
    /// `dir`'s space (RULES.md D3592). The default has no journal.
    fn journaling(&self, _dir: &Path) -> bool {
        false
    }
    /// \[EXTENSION\] Puts what `dir`'s journal holds that the store does
    /// not, and a manifest covering it, as the job `turborel-journal` does
    /// each STORAGE.JOURNAL_FLUSH_MS (RULES.md D3592). The default has none
    /// to put.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it is fenced, or the store cannot be written.
    fn flush_journal(&self, _dir: &Path) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] Ends `dir`'s journal as its database closes: all it
    /// holds is put, with a manifest naming no journal, and it is removed
    /// (RULES.md D3595). The default has none to end.
    ///
    /// # Errors
    ///
    /// As `flush_journal`; SQLCODE -915 if it cannot be removed.
    fn end_journal(&self, _dir: &Path) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] Has `wake` asked for a flush once a journal holds
    /// STORAGE.JOURNAL_BYTES past what the store holds (RULES.md D3592).
    fn wake_journal(&self, _wake: super::Wake) {}
    /// \[EXTENSION\] Makes STORAGE.JOURNAL_BYTES `bytes` (RULES.md D3592).
    fn journal_bytes(&self, _bytes: u64) {}
    /// \[EXTENSION\] The id of the journal the claim of `dir`'s space gave
    /// up, once, if it gave one up (RULES.md D3594).
    fn discarded(&self, _dir: &Path) -> Option<String> {
        None
    }
    /// \[EXTENSION\] Makes the space of `dir` ready for a restore into it
    /// (RULES.md D3591). A space a restore or a removal left cut short is
    /// removed, and the space is marked, so no other opener takes it until
    /// `end_restore`, while this file system claims it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a database is at `dir`; -915 if the store cannot be
    /// read or written.
    fn begin_restore(&self, dir: &Path) -> Result<()>;
    /// \[EXTENSION\] Removes the mark of a restore into `dir`, the
    /// database whole (RULES.md D3591).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be written.
    fn end_restore(&self, dir: &Path) -> Result<()>;
    /// \[EXTENSION\] Whether the space of `dir` is marked by a restore not
    /// yet whole, under way or cut short, so a cluster's page node knows a
    /// copy of a range it was making cut short (RULES.md D3591, D3731). The
    /// default marks none.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read.
    fn restoring(&self, _dir: &Path) -> Result<bool> {
        Ok(false)
    }
    /// \[EXTENSION\] The name the records of a restore in place of `dir`
    /// are kept under (RULES.md D3752).
    fn restore_log(&self, dir: &Path) -> String;
    /// \[EXTENSION\] Decides the restore in place of `dir` that `intent`
    /// describes, its parent `dir` itself, its records' object put already
    /// (RULES.md D3752). The checkpoint is pinned, and then the intent is
    /// put, which is the decision.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `dir` is not open here, the checkpoint is not kept,
    /// or a restore is decided already; -915 if the store cannot be
    /// written.
    fn intend_restore(&self, dir: &Path, intent: &Descriptor) -> Result<()>;
    /// \[EXTENSION\] The restore in place of `dir` decided, if one is
    /// (RULES.md D3752).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read, -916 if the intent is
    /// damaged.
    fn restore_intent(&self, dir: &Path) -> Result<Option<Descriptor>>;
    /// \[EXTENSION\] Puts the space of `dir`, open nowhere, back to the
    /// checkpoint `intent` names, by a manifest after its newest, as the
    /// copy's first is made, its pins kept and the checkpoints after the
    /// branch let go but those pinned (RULES.md D3752). Done again, it puts
    /// it back again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the checkpoint is not kept; -915 if the store cannot
    /// be read or written, or another opener wrote the space meanwhile.
    fn rewind(&self, dir: &Path, intent: &Descriptor) -> Result<()>;
    /// \[EXTENSION\] Takes away the restore in place of `dir` decided, as
    /// it is finished (RULES.md D3752). None decided is taken away already.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be written.
    fn end_restore_in_place(&self, dir: &Path) -> Result<()>;
    /// \[EXTENSION\] Lets go the pin and the records' object of a restore
    /// in place of `dir`, open here, finished, unless one is decided
    /// (RULES.md D3752). Those let go already are let go.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read or written.
    fn let_go_restore(&self, dir: &Path) -> Result<()>;
}

/// The refusal of `why`, a misuse of the API.
fn refused(why: &str) -> crate::error::SqlError {
    crate::error::SqlError::new(crate::error::Code::Api, format!("[DESIGN] RULES.md D1539: {why}"))
}

impl StoreFileSystem {
    /// The space locked at `dir`.
    pub(super) fn locked_space(&self, dir: &Path) -> Result<Arc<Space>> {
        let found = space_of(&self.shared, dir)?.filter(|(_, rel)| rel.as_os_str().is_empty());
        found.map(|(space, _)| space).ok_or_else(|| refused(&format!("{} is not a database open on the store", dir.display())))
    }

    /// Drops what a making of copy `copy` of `dir` cut short before its pin
    /// left: its records, its descriptor naming `dir`, and no manifest.
    fn drop_unmade(&self, dir: &Path, copy: &Path) -> Result<()> {
        let name = keys::space_name(copy);
        let ours = match get_if(&self.shared, &keys::marked(&name, DESCRIPTOR))? {
            Some(bytes) => Descriptor::decode(&keys::marked(&name, DESCRIPTOR), &bytes)?.parent == dir,
            None => true,
        };
        let objects = list(&self.shared, &format!("{name}/-"))?;
        if !ours || objects.is_empty() || !list(&self.shared, &keys::manifests(&name))?.is_empty() {
            return Err(refused(&format!("{} is no copy of this database", copy.display())));
        }
        super::moved::remove_space(&self.shared, &name)
    }

    /// The manifest of kept checkpoint `through` of `space`, whose object
    /// must name it.
    pub(super) fn kept_manifest(&self, space: &Space, through: u64) -> Result<Manifest> {
        let Some(seq) = space.live()?.kept.iter().find(|k| k.through == through).map(|k| k.seq) else {
            return Err(refused(&format!("checkpoint {through} of {} is not kept", space.dir.display())));
        };
        let object = keys::checkpoint(&space.name, through, seq);
        if CheckpointObject::decode(&object, &get(&self.shared, &object)?)?.seq != seq {
            return Err(refused(&format!("checkpoint {through} of {} names another manifest", space.dir.display())));
        }
        let name = keys::manifest(&space.name, seq);
        Manifest::decode(&name, &get(&self.shared, &name)?)
    }
}

impl Versions for StoreFileSystem {
    fn checkpointed(&self, dir: &Path, checkpointed: &Checkpointed) -> Result<Option<u64>> {
        let space = self.locked_space(dir)?;
        let seq = space.commit_keeping(&self.shared, checkpointed)?;
        let object = CheckpointObject {
            seq,
            own: (Lsn(checkpointed.through), Lsn(checkpointed.start)),
            streams: checkpointed.streams.clone(),
            wall: checkpointed.wall,
            highest: (checkpointed.highest_id, checkpointed.highest_timestamp),
            image: checkpointed.image.clone(),
        };
        put_new(&self.shared, &keys::checkpoint(&space.name, checkpointed.through, seq), &object.encode())?;
        super::history::swept(&self.shared, &space, sweep(&self.shared, &space))?;
        let since = checkpointed.now.saturating_sub(checkpointed.retain);
        let live = space.live()?;
        Ok(live.kept.iter().filter(|k| k.taken >= since && checkpointed.retain > 0).map(|k| k.start).min())
    }

    fn checkpoints(&self, dir: &Path) -> Result<Vec<KeptCheckpoint>> {
        let space = self.locked_space(dir)?;
        let made: Vec<String> = list(&self.shared, &format!("{}/{}/", space.name, keys::CHECKPOINTS))?;
        let kept = space.live()?.kept.clone();
        Ok(kept
            .iter()
            .filter(|k| made.contains(&keys::checkpoint(&space.name, k.through, k.seq)))
            .map(|k| KeptCheckpoint { through: k.through, start: k.start, wall: k.wall, manifest: k.seq, taken: k.taken })
            .collect())
    }

    fn store(&self) -> Arc<dyn BackupTarget> {
        Arc::clone(&self.shared.store)
    }

    fn branch_log(&self, to: &Path) -> String {
        keys::marked(&keys::space_name(to), keys::BRANCH_LOG)
    }

    fn branch(&self, dir: &Path, branch: &Branch) -> Result<()> {
        let space = self.locked_space(dir)?;
        let to = keys::space_name(&branch.to);
        if !apart(dir, &branch.to) {
            return Err(refused(&format!("a copy's directory {} must lie apart from its parent's", branch.to.display())));
        }
        if !list(&self.shared, &keys::manifests(&to))?.is_empty() || space_of(&self.shared, &branch.to)?.is_some() {
            return Err(refused(&format!("something is at {} already", branch.to.display())));
        }
        let parent = self.kept_manifest(&space, branch.descriptor.checkpoint)?;
        space.pin(&self.shared, Pin { copy: branch.to.clone(), through: branch.descriptor.checkpoint })?;
        // A descriptor with no manifest is a branch's cut short, put again.
        let descriptor = keys::marked(&to, DESCRIPTOR);
        if get_if(&self.shared, &descriptor)?.is_some() {
            self.shared.store.remove(&descriptor)?;
        }
        put_new(&self.shared, &descriptor, &branch.descriptor.encode())?;
        let first = first_manifest(parent);
        if !put_new(&self.shared, &keys::manifest(&to, first.seq), &first.encode())? {
            return Err(refused(&format!("something is at {} already", branch.to.display())));
        }
        Ok(())
    }

    fn copy_of(&self, dir: &Path) -> Result<Option<CopyOf>> {
        let name = keys::space_name(dir);
        let Some(bytes) = get_if(&self.shared, &keys::marked(&name, DESCRIPTOR))? else { return Ok(None) };
        let descriptor = Descriptor::decode(&keys::marked(&name, DESCRIPTOR), &bytes)?;
        let settled = get_if(&self.shared, &keys::marked(&name, SETTLED))?.is_some();
        Ok(Some(CopyOf { descriptor, settled }))
    }

    fn unsettle(&self, dir: &Path) -> Result<()> {
        let name = keys::space_name(dir);
        let Some(last) = newest(&self.shared, &name)? else { return Ok(()) };
        if last.seq <= FIRST_SEQ {
            return Ok(());
        }
        let first_name = keys::manifest(&name, FIRST_SEQ);
        let first = Manifest::decode(&first_name, &get(&self.shared, &first_name)?)?;
        let reset = Manifest { seq: last.seq.saturating_add(1), epoch: last.epoch, ..first };
        if put_new(&self.shared, &keys::manifest(&name, reset.seq), &reset.encode())? { Ok(()) } else { Err(crate::disk::io::locked(dir)) }
    }

    fn settle(&self, dir: &Path) -> Result<()> {
        // A mark put twice is one mark, so a settled copy that settles
        // again after a crash finds it there and is settled.
        put_new(&self.shared, &keys::marked(&keys::space_name(dir), SETTLED), &[]).map(|_| ())
    }

    fn copies(&self, dir: &Path) -> Result<Vec<(PathBuf, u64)>> {
        Ok(self.locked_space(dir)?.live()?.pins.iter().map(|p| (p.copy.clone(), p.through)).collect())
    }

    fn drop_copy(&self, dir: &Path, copy: &Path) -> Result<()> {
        let space = self.locked_space(dir)?;
        if !space.live()?.pins.iter().any(|p| p.copy == copy) {
            return self.drop_unmade(dir, copy);
        }
        if lock(&self.shared.spaces)?.contains_key(copy) {
            return Err(refused(&format!("{} is open", copy.display())));
        }
        let name = keys::space_name(copy);
        if newest(&self.shared, &name)?.is_some_and(|m| !m.pins.is_empty()) {
            return Err(refused(&format!("{} has copies of its own, dropped first", copy.display())));
        }
        super::moved::remove_space(&self.shared, &name)?;
        space.unpin(&self.shared, copy)
    }

    fn open_as_of(&self, dir: &Path, through: u64, path: &Path) -> Result<Box<dyn DiskFile>> {
        let space = self.locked_space(dir)?;
        let manifest = self.kept_manifest(&space, through)?;
        let rel = path.strip_prefix(dir).map_err(|_| refused(&format!("{} is not in {}", path.display(), dir.display())))?;
        let entry = manifest.files.get(rel).ok_or_else(|| failed("open", path, "it was not there at the checkpoint"))?;
        let tree = super::nodes::tree_of(&self.shared, &entry.leaves)?;
        let origin = Arc::new(keys::Origin { space: space.name.clone(), file: entry.id });
        let file = Arc::new(super::file::StoredFile::from_entry(origin, entry, tree));
        Ok(super::handle::read_only(file, space, Arc::clone(&self.shared), path))
    }

    fn history(&self, dir: &Path) -> Result<super::HistoryCount> {
        // A store that keeps no history, a compute node's, has none to tell
        // (RULES.md D3736).
        if !self.shared.store.keeps_history() {
            return Ok(super::HistoryCount::NoStore);
        }
        let space = self.locked_space(dir)?;
        Ok(lock(&space.history)?.read())
    }

    fn count_history(&self, dir: &Path) -> Result<()> {
        // A database that holds no claim here, a standby's, has none to
        // count, nor one whose store keeps no history.
        let Ok(space) = self.locked_space(dir) else { return Ok(()) };
        if !self.shared.store.keeps_history() {
            return Ok(());
        }
        super::history::walk(&self.shared, &space)
    }

    fn file_bytes(&self, dir: &Path) -> Result<Option<u64>> {
        let Ok(space) = self.locked_space(dir) else { return Ok(None) };
        let durable = Arc::clone(&space.live()?.durable);
        Ok(Some(durable.files.values().fold(0_u64, |sum, file| sum.saturating_add(file.size))))
    }

    fn counts(&self) -> super::StoreCounts {
        StoreFileSystem::counts(self)
    }

    fn confirm_claim(&self, dir: &Path) -> Result<bool> {
        let Ok(space) = self.locked_space(dir) else { return Ok(true) };
        space.confirm(&self.shared)
    }

    fn journaling(&self, dir: &Path) -> bool {
        self.locked_space(dir).is_ok_and(|space| space.journaled().unwrap_or(false))
    }

    fn flush_journal(&self, dir: &Path) -> Result<()> {
        let Ok(space) = self.locked_space(dir) else { return Ok(()) };
        space.flush(&self.shared)
    }

    fn end_journal(&self, dir: &Path) -> Result<()> {
        let Ok(space) = self.locked_space(dir) else { return Ok(()) };
        space.end_journal(&self.shared)
    }

    fn wake_journal(&self, wake: super::Wake) {
        // A poisoned lock is a panic elsewhere, which reports itself.
        if let Ok(mut held) = self.shared.wake.lock() {
            *held = Some(wake);
        }
    }

    fn journal_bytes(&self, bytes: u64) {
        self.shared.journal_bound.store(bytes, std::sync::atomic::Ordering::Release);
    }

    fn discarded(&self, dir: &Path) -> Option<String> {
        self.shared.discarded.lock().ok()?.remove(dir)
    }

    fn begin_restore(&self, dir: &Path) -> Result<()> {
        self.mark_restore(dir)
    }

    fn end_restore(&self, dir: &Path) -> Result<()> {
        self.unmark_restore(dir)
    }

    fn restoring(&self, dir: &Path) -> Result<bool> {
        self.marked_restore(dir)
    }

    fn restore_log(&self, dir: &Path) -> String {
        keys::marked(&keys::space_name(dir), keys::RESTORE_LOG)
    }

    fn intend_restore(&self, dir: &Path, intent: &Descriptor) -> Result<()> {
        self.intend_in_place(dir, intent)
    }

    fn restore_intent(&self, dir: &Path) -> Result<Option<Descriptor>> {
        self.intent_in_place(dir)
    }

    fn rewind(&self, dir: &Path, intent: &Descriptor) -> Result<()> {
        self.rewind_in_place(dir, intent)
    }

    fn end_restore_in_place(&self, dir: &Path) -> Result<()> {
        self.end_in_place(dir)
    }

    fn let_go_restore(&self, dir: &Path) -> Result<()> {
        self.let_go_in_place(dir)
    }
}

/// The number of a copy's first manifest, which its sweep keeps until it
/// is settled, as an opening cut short puts the copy back by it.
pub(super) const FIRST_SEQ: u64 = 1;

/// The first manifest of a copy of the checkpoint whose manifest is
/// `parent`. It names the parent's files but its log, which the copy
/// makes anew, and its member file, and nothing of its pins or
/// checkpoints.
pub(super) fn first_manifest(parent: Manifest) -> Manifest {
    let log = Path::new(crate::db::LOG_DIR);
    // The member file is its node's own (RULES.md D3670), so the copy's
    // first opening records what the copy is.
    let member = Path::new(crate::db::MEMBER_FILE);
    let files = parent.files.into_iter().filter(|(p, _)| !p.starts_with(log) && p.as_path() != member).collect();
    Manifest {
        seq: FIRST_SEQ,
        epoch: 1,
        next_file: parent.next_file,
        dirs: parent.dirs,
        files,
        pins: Vec::new(),
        kept: Vec::new(),
        journal: None,
    }
}

/// Keeps what `kept` says should stay, of `checkpointed`: the newest, those
/// taken within the retention, and those pinned.
pub(crate) fn retained(kept: &mut Vec<Kept>, pins: &[Pin], checkpointed: &Checkpointed) {
    let since = checkpointed.now.saturating_sub(checkpointed.retain);
    let newest = kept.iter().map(|k| k.through).max();
    kept.retain(|k| {
        Some(k.through) == newest || (checkpointed.retain > 0 && k.taken >= since) || pins.iter().any(|p| p.through == k.through)
    });
}

/// A copy's directory must not lie within its parent's or hold it.
fn apart(parent: &Path, copy: &Path) -> bool {
    !parent.starts_with(copy) && !copy.starts_with(parent)
}

#[cfg(test)]
mod tests;
