//! \[EXTENSION\] Copies of a database kept on a store (RULES.md D1538 to
//! D1543). A copy is made from a checkpoint the store keeps, at or before
//! the point asked for, and the parent's log records after it to that
//! point. Its files are the checkpoint's, shared with the parent and
//! never written by either again, so it is made in the time of a few
//! puts however large the database is. The records are put as one object
//! of the copy's own (`backup/object.rs`). The copy's descriptor and first
//! manifest are put, and the parent's manifest pins the checkpoint. The
//! copy is then a database any opener of the store opens.
//!
//! The first opening of a copy recovers it as a restore is recovered,
//! through a seeded log of those records (`backup/seeded.rs`), as after a
//! crash at the point. It begins its own timeline (RULES.md D165), and a
//! checkpoint lets the seed go. Then it is marked settled. An opening cut
//! short puts the copy back as it was made and is begun again.
//!
//! The point is a position of the log, the one a distributed read's parts
//! name too, through which every committed transaction is held (RULES.md
//! D1545).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::backup::history::Entry;
use crate::backup::object::{ObjectOut, Writing};
use crate::backup::seed::{RecoveryTarget, Seed, SeedPart, Step, step};
use crate::backup::seeded::SeededLogs;
use crate::backup::timeline::Lineage;
use crate::backup::{BackupTarget, POSITION_BYTES};
use crate::bytes::Put;
use crate::db::backup::KeptRecords;
use crate::db::files::{DatabaseFiles, Mode};
use crate::db::{Database, MEMBER, OpenOptions, Opened, api, record_member_file};
use crate::disk::io::FileSystem;
use crate::disk::store::{Branch, Descriptor, KeptCheckpoint};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::record::marks::{point_name, restored_branch};
use crate::log::{FileLogOptions, Log, Lsn, MemoryLog};
use crate::settings::{ARCHIVE_MODE, ARCHIVE_TARGET, ARCHIVE_TIMELINE};

/// \[EXTENSION\] A copy of a database to make (RULES.md D1543).
#[derive(Debug, Clone)]
pub struct CopyOptions {
    /// The copy's directory, on the same store, not there yet. A relative
    /// one is beside this database's, in its directory's parent.
    pub dir: PathBuf,
    /// The point it is a copy as of.
    pub target: RecoveryTarget,
}

/// \[EXTENSION\] A copy made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyReport {
    /// The parent's checkpoint its files are as of.
    pub checkpoint: Lsn,
    /// The last record of the parent's it holds, its branch point.
    pub branch: Lsn,
    /// The parent's records it holds past the checkpoint.
    pub records: u64,
    /// The timeline it begins.
    pub timeline: u32,
}

/// \[EXTENSION\] A copy relation a database is in, as
/// INFORMATION_SCHEMA.DATABASE_COPIES shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyEntry {
    /// The parent's directory.
    pub parent: PathBuf,
    /// The copy's directory.
    pub copy: PathBuf,
    /// The parent's checkpoint the copy's files are as of.
    pub checkpoint: Lsn,
    /// The copy's branch point.
    pub branch: Lsn,
    /// The copy's timeline.
    pub timeline: u32,
    /// When it was made, microseconds from 1970.
    pub made: i64,
    /// Whether its first opening finished.
    pub settled: bool,
}

/// The refusal of a database not kept on a store.
pub(super) fn no_store() -> SqlError {
    api("[EXTENSION] RULES.md D1543: only a database whose files STORAGE.STORE keeps has copies")
}

/// The refusal of a point the kept checkpoints and log do not reach.
pub(super) fn not_reached(target: &RecoveryTarget) -> SqlError {
    let point = named(target);
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D1538: no checkpoint kept and the log after it reach {point}"))
        .with_state(SqlState::RECOVERY_TARGET_NOT_REACHED)
}

/// The kept checkpoint a copy as of `target` is made from, the newest at
/// or before it. A restore point is at `point`, its position the history
/// noted, or nowhere if none of its name was made.
fn checkpoint_for(kept: &[KeptCheckpoint], target: &RecoveryTarget, point: Option<Lsn>) -> Option<KeptCheckpoint> {
    let at_or_before = |k: &&KeptCheckpoint| match target {
        RecoveryTarget::End => true,
        RecoveryTarget::Position(p) => k.through <= p.0,
        RecoveryTarget::Time(t) => k.wall <= *t,
        RecoveryTarget::Point(_) => point.is_some_and(|p| k.through <= p.0),
    };
    kept.iter().rev().find(at_or_before).copied()
}

/// The position of restore point `name` the history notes, if one was
/// made.
fn point_of(history: &[Entry], name: &str) -> Option<Lsn> {
    history.iter().find_map(|entry| match entry {
        Entry::Point { name: made, position, .. } => (made == name).then_some(*position),
        Entry::Backup(_) | Entry::Archived(_) | Entry::Removed(_) | Entry::Restored { .. } | Entry::Began { .. } => None,
    })
}

/// Copy directory `copy`, a relative one beside database directory `dir`,
/// in its parent.
fn beside(dir: &Path, copy: &Path) -> PathBuf {
    if copy.is_relative()
        && let Some(parent) = dir.parent()
    {
        return parent.join(copy);
    }
    copy.to_path_buf()
}

/// The records a copy holds, put, and how far they went.
pub(super) struct Taken {
    pub(super) last: Option<Lsn>,
    pub(super) records: u64,
    pub(super) met: bool,
}

/// The refusal of a point reached only by reading across the mark at `at`
/// of a range restored in place, which undid the log after `branch`
/// (RULES.md D3751).
fn across(target: &RecoveryTarget, (at, branch): (Lsn, u64)) -> SqlError {
    let msg = format!(
        "[EXTENSION] RULES.md D3751: {} is reached only across the restore in place at position {}, which undid the log after position {branch}",
        named(target),
        at.0
    );
    SqlError::new(Code::Api, msg).with_state(SqlState::RECOVERY_TARGET_NOT_REACHED)
}

/// The refusal of a point at `q` a restore in place undid, the one whose
/// mark at `at` undid the log after `branch` (RULES.md D3751).
fn undone(target: &RecoveryTarget, q: Lsn, (at, branch): (Lsn, u64)) -> SqlError {
    let msg = format!(
        "[EXTENSION] RULES.md D3751: {} at position {} was undone by the restore in place at position {}, which undid the log after position {branch}",
        named(target),
        q.0,
        at.0
    );
    SqlError::new(Code::Api, msg).with_state(SqlState::RECOVERY_TARGET_NOT_REACHED)
}

/// The point `target` names, as a refusal says it.
fn named(target: &RecoveryTarget) -> String {
    match target {
        RecoveryTarget::End => "the log's end".to_owned(),
        RecoveryTarget::Position(p) => format!("position {}", p.0),
        RecoveryTarget::Time(t) => format!("the time {t} microseconds from 1970"),
        RecoveryTarget::Point(name) => format!("restore point {name}"),
    }
}

/// Puts the records of `log` from `from` to `target` as object `name` of
/// `store`, as the module says. A read that meets the mark of a range
/// restored in place before its point is refused, as the records on either
/// side of it are of two histories (RULES.md D3751).
pub(super) fn take_records(
    log: &dyn Log,
    (store, name, writing): (&dyn BackupTarget, &str, &Writing),
    from: Lsn,
    target: &RecoveryTarget,
) -> Result<Taken> {
    let end = log.end();
    let mut object = ObjectOut::begin(store, name, writing)?;
    let mut taken = Taken { last: None, records: 0, met: matches!(target, RecoveryTarget::End | RecoveryTarget::Time(_)) };
    for read in log.read_from(from) {
        let (at, bytes) = read?;
        if at >= end {
            break;
        }
        if let Some(branch) = restored_branch(&bytes) {
            return Err(across(target, (at, branch)));
        }
        let served = step(target, at, &bytes);
        if matches!(served, Step::Stop) {
            taken.met = true;
            break;
        }
        let mut payload = Vec::with_capacity(bytes.len().saturating_add(POSITION_BYTES));
        payload.put_u64(at.0);
        payload.extend_from_slice(&bytes);
        object.block(&payload)?;
        (taken.last, taken.records) = (Some(at), taken.records.saturating_add(1));
        if matches!(served, Step::ServeLast) {
            taken.met = true;
            break;
        }
    }
    if !taken.met {
        return Ok(taken);
    }
    // The records are made durable in the parent before the copy holds
    // them, as a backup's are.
    if let Some(at) = taken.last {
        log.sync(at)?;
    }
    object.finish()?;
    Ok(taken)
}

impl Database {
    /// \[EXTENSION\] Makes a copy of this database as `options` say, as
    /// the module says (RULES.md D1543). It never writes a file of this
    /// database's, only its manifest's pin.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is not kept on a store, or something
    /// is at the copy's directory; SQLCODE -900 (SQLSTATE 0A000) if the
    /// store keeps no copy, as a cluster's compute node's does not of a
    /// directory that is no range (RULES.md D3550, D3730); SQLCODE -910
    /// (SQLSTATE TBB02) if no kept checkpoint and the log reach the point;
    /// else as the store fails.
    pub fn create_copy(&self, options: &CopyOptions) -> Result<CopyReport> {
        let files = self.exported_files()?;
        let store = files.dir.0.versions().ok_or_else(no_store)?.store();
        // A store that has its copies made elsewhere, where they last, makes
        // this one so (RULES.md D3730).
        if let Some(made) = store.copy_elsewhere(&files.dir.1, &beside(&files.dir.1, &options.dir), &options.target) {
            return made;
        }
        // Refused before the checkpoint and before anything is written, so
        // a copy that would be lost leaves no trace of itself.
        store.admits_copy()?;
        if matches!(options.target, RecoveryTarget::End) {
            self.checkpoint()?;
        }
        // No checkpoint drops a kept checkpoint or truncates the log while
        // the copy reads them.
        let hold = files.checkpointer.taking.hold("a copy")?;
        let made = self.copy_held(&files, options);
        files.checkpointer.taking.leave(hold);
        made
    }

    /// `create_copy`'s work, the checkpoints' turn held.
    fn copy_held(&self, files: &DatabaseFiles, options: &CopyOptions) -> Result<CopyReport> {
        let (fs, dir) = (&files.dir.0, &files.dir.1);
        let versions = fs.versions().ok_or_else(no_store)?;
        let kept = versions.checkpoints(dir)?;
        let k = self.copy_checkpoint(&kept, &options.target)?;
        let st = self.snapshot()?;
        let log = st.log.clone().ok_or_else(|| api("[EXTENSION] a database kept in files has a log"))?;
        let (writing, _) = self.backup_formats()?;
        let to = beside(dir, &options.dir);
        let (store, name) = (versions.store(), versions.branch_log(&to));
        // The records of a making cut short, of a copy never made, go.
        if !fs.exists(&to)? && store.list(&name)?.contains(&name) {
            store.remove(&name)?;
        }
        let taken = take_records(&*log, (&*store, &name, &writing), Lsn(k.start), &options.target)?;
        if !taken.met {
            return Err(not_reached(&options.target));
        }
        let branch = taken.last.unwrap_or(Lsn(k.through));
        let parent_timeline = u32::try_from(st.settings.integer(ARCHIVE_TIMELINE)).unwrap_or(1);
        // The lineage is the one the copy's first opening records, of the
        // history the two share, so the copy claims as its own the history
        // written here (RULES.md D1598).
        let wall = st.clock.now();
        let lineage = Lineage::after(self.own_ancestry(parent_timeline)?, (parent_timeline, branch), wall);
        let next = self.next_timeline(self.copy_archive()?.as_ref(), (parent_timeline, &lineage))?;
        let descriptor =
            Descriptor { parent: dir.clone(), checkpoint: k.through, branch: branch.0, timeline: next, wall, log: name, order: Vec::new() };
        versions.branch(dir, &Branch { to, descriptor })?;
        Ok(CopyReport { checkpoint: Lsn(k.through), branch, records: taken.records, timeline: next })
    }

    /// Takes a checkpoint of a database on a store that keeps none yet, as
    /// one just made, so a copy may be made as of any point since its first
    /// opening (RULES.md D1542).
    ///
    /// # Errors
    ///
    /// As `checkpoint`.
    pub(in crate::db) fn first_kept(&self) -> Result<()> {
        let files = self.exported_files()?;
        if let Some(versions) = files.dir.0.versions()
            && versions.checkpoints(&files.dir.1)?.is_empty()
        {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// The kept checkpoint of `kept` a copy as of `target` is made from.
    /// A position a restore in place undid is refused (RULES.md D3751).
    pub(super) fn copy_checkpoint(&self, kept: &[KeptCheckpoint], target: &RecoveryTarget) -> Result<KeptCheckpoint> {
        let point = match target {
            RecoveryTarget::Point(name) => match point_of(&self.backup_history()?, name) {
                Some(at) => Some(at),
                None => self.point_in_log(kept, name)?,
            },
            RecoveryTarget::End | RecoveryTarget::Position(_) | RecoveryTarget::Time(_) => None,
        };
        if let Some(q) = point.or(match target {
            RecoveryTarget::Position(p) => Some(*p),
            RecoveryTarget::End | RecoveryTarget::Time(_) | RecoveryTarget::Point(_) => None,
        }) && let Some(mark) = self.restores_in_log(kept)?.into_iter().find(|(at, branch)| *branch < q.0 && q <= *at)
        {
            return Err(undone(target, q, mark));
        }
        checkpoint_for(kept, target, point).ok_or_else(|| not_reached(target))
    }

    /// The marks of the restores in place in the log from the oldest of
    /// `kept`, each at its position with the branch it undid the log after
    /// (RULES.md D3751).
    fn restores_in_log(&self, kept: &[KeptCheckpoint]) -> Result<Vec<(Lsn, u64)>> {
        let Some(oldest) = kept.first() else { return Ok(Vec::new()) };
        let Some(log) = self.snapshot()?.log.clone() else { return Ok(Vec::new()) };
        let end = log.end();
        let mut marks = Vec::new();
        for read in log.read_from(Lsn(oldest.start)) {
            let (at, bytes) = read?;
            if at >= end {
                break;
            }
            marks.extend(restored_branch(&bytes).map(|branch| (at, branch)));
        }
        Ok(marks)
    }

    /// The position of restore point `name` in the log from the oldest of
    /// `kept`, if one of that name is there. A database whose restore
    /// points another node made, as a page node's range's are its compute
    /// node's, has none of them in its history, but every one in its log
    /// (RULES.md D3738).
    fn point_in_log(&self, kept: &[KeptCheckpoint], name: &str) -> Result<Option<Lsn>> {
        let Some(oldest) = kept.first() else { return Ok(None) };
        let Some(log) = self.snapshot()?.log.clone() else { return Ok(None) };
        let end = log.end();
        for read in log.read_from(Lsn(oldest.start)) {
            let (at, bytes) = read?;
            if at >= end {
                break;
            }
            if point_name(&bytes).as_deref() == Some(name) {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// The archive this database's log goes to, if it is archived.
    pub(super) fn copy_archive(&self) -> Result<Option<Arc<dyn BackupTarget>>> {
        let st = self.snapshot()?;
        let location = st.settings.word(ARCHIVE_TARGET).to_owned();
        if !st.settings.is_on(ARCHIVE_MODE) || location.is_empty() {
            return Ok(None);
        }
        self.open_target(&location).map(Some)
    }

    /// \[EXTENSION\] Drops copy `copy` of this database, every object of
    /// its own and the pin of its checkpoint (RULES.md D1543).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is not kept on a store, `copy` is no
    /// copy of it, has copies of its own, or is open here; else as the
    /// store fails.
    pub fn drop_copy(&self, copy: &Path) -> Result<()> {
        let files = self.exported_files()?;
        let versions = files.dir.0.versions().ok_or_else(no_store)?;
        versions.drop_copy(&files.dir.1, &beside(&files.dir.1, copy))
    }

    /// \[EXTENSION\] The copy relations this database is in, as parent and
    /// as copy (RULES.md D1543). A database not kept on a store is in
    /// none.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read.
    pub fn copies(&self) -> Result<Vec<CopyEntry>> {
        self.files()?.map_or(Ok(Vec::new()), |files| entries(&files))
    }

    /// \[EXTENSION\] Opens copy `dir` of `fs` the first time, recovering it
    /// as the module says, if it is a copy not yet settled. `None` if it is
    /// not.
    ///
    /// # Errors
    ///
    /// As `open_files`, and as the store fails.
    pub(in crate::db) fn open_copy(&self, fs: &Arc<dyn FileSystem>, dir: &Path, options: &OpenOptions) -> Result<Option<Opened>> {
        let Some(versions) = fs.versions() else { return Ok(None) };
        let Some(of) = versions.copy_of(dir)?.filter(|of| !of.settled) else { return Ok(None) };
        if self.log_storage_set()?.is_some() {
            return Err(api(
                "[EXTENSION] RULES.md D1539: a copy is first opened with the log of its parent's records, and another was set",
            ));
        }
        versions.unsettle(dir)?;
        let (_, reading) = self.backup_formats()?;
        let part = SeedPart { target: versions.store(), object: of.descriptor.log.clone(), upto: None };
        let seed = Arc::new(Seed::new(vec![part], reading, RecoveryTarget::End));
        let highest = Lsn(of.descriptor.branch.max(of.descriptor.checkpoint));
        self.set_log_storage(Box::new(SeededLogs::new(Arc::clone(&seed), highest, FileLogOptions::default())))?;
        let opened = self.open_files_to(fs, dir, options, Mode::Serve)?;
        if !seed.reached()?.met {
            return Err(not_reached(&RecoveryTarget::End));
        }
        self.copy_began(&of.descriptor)?;
        self.checkpoint()?;
        versions.settle(dir)?;
        Ok(Some(opened))
    }

    /// \[EXTENSION\] Opens copy `dir` of the store `fs` the first time, as
    /// `open_files` does, recovering it to its point and beginning its
    /// timeline, with the records it writes of its own, its recovery's and
    /// its checkpoint's, kept in memory numbered one by one past its point,
    /// and closes it (RULES.md D3731). It is then settled, and the database
    /// recovers from that checkpoint through those records alone. The log's
    /// end and the records its checkpoint did not let go are returned. A cluster's page node so makes a copy of a range a range,
    /// the records the first of its log.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `fs` is no store, `dir` is no copy not yet settled,
    /// or this database holds files or a log storage already; as
    /// `open_files` and as the store fails, the copy then left unsettled.
    pub fn settle_copy_kept(&self, fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<(Lsn, KeptRecords)> {
        let versions = fs.versions().ok_or_else(no_store)?;
        let Some(of) = versions.copy_of(dir)?.filter(|of| !of.settled) else {
            return Err(api(format!("[EXTENSION] RULES.md D3731: {} is no copy not yet opened", dir.display())));
        };
        if self.files()?.is_some() || self.log_storage_set()?.is_some() {
            return Err(api("[EXTENSION] RULES.md D3731: a copy is settled by a database of nothing yet, with no log storage of its own"));
        }
        versions.unsettle(dir)?;
        let (_, reading) = self.backup_formats()?;
        let part = SeedPart { target: versions.store(), object: of.descriptor.log.clone(), upto: None };
        let seed = Arc::new(Seed::new(vec![part], reading, RecoveryTarget::End));
        let highest = Lsn(of.descriptor.branch.max(of.descriptor.checkpoint));
        let kept = Arc::new(MemoryLog::after(highest));
        self.set_log_storage(Box::new(SeededLogs::onto(Arc::clone(&seed), Arc::<MemoryLog>::clone(&kept))))?;
        let settled = self.settled_kept((fs, dir), &seed, &of.descriptor);
        if settled.is_err() {
            // The failure is what is told; the copy stays unsettled.
            let _ = self.close_made();
        }
        settled?;
        // The records the checkpoint needs none of are let go, so those
        // kept may be none, and the log goes on at its end.
        Ok((kept.end(), kept.read_from(Lsn(0)).collect::<Result<KeptRecords>>()?))
    }

    /// `settle_copy_kept`'s work, its log storage set: the copy opened,
    /// recovered through `seed`, begun, checkpointed, settled and closed.
    fn settled_kept(&self, (fs, dir): (&Arc<dyn FileSystem>, &Path), seed: &Arc<Seed>, descriptor: &Descriptor) -> Result<()> {
        let versions = fs.versions().ok_or_else(no_store)?;
        self.open_files_to(fs, dir, &OpenOptions::default(), Mode::Serve)?;
        if !seed.reached()?.met {
            return Err(not_reached(&RecoveryTarget::End));
        }
        self.copy_began(descriptor)?;
        // Opened alone, it is a member of its range's group from then on, as
        // its page node follows it (RULES.md D3670), recorded before the
        // checkpoint that keeps the record.
        record_member_file(&**fs, dir, MEMBER)?;
        self.checkpoint()?;
        versions.settle(dir)?;
        self.close_made()
    }

    /// Begins the timeline of the copy `descriptor` describes, opened the
    /// first time. It follows its parent's, which the copy's settings still
    /// name, and its lineage is recorded as its making claimed it (RULES.md
    /// D1598).
    fn copy_began(&self, descriptor: &Descriptor) -> Result<()> {
        let parent_timeline = u32::try_from(self.snapshot()?.settings.integer(ARCHIVE_TIMELINE)).unwrap_or(1);
        let lineage = Lineage::after(self.own_ancestry(parent_timeline)?, (parent_timeline, Lsn(descriptor.branch)), descriptor.wall);
        self.begin_timeline(descriptor.timeline, lineage)
    }
}

/// The copy relations the database of `files` is in, as `copies` says.
///
/// # Errors
///
/// SQLCODE -915 if the store cannot be read.
pub(in crate::db) fn entries(files: &DatabaseFiles) -> Result<Vec<CopyEntry>> {
    let (fs, dir) = (&files.dir.0, &files.dir.1);
    let Some(versions) = fs.versions() else { return Ok(Vec::new()) };
    let mut entries = Vec::new();
    if let Some(of) = versions.copy_of(dir)? {
        entries.push(entry_of(dir, &of.descriptor, of.settled));
    }
    for (copy, _) in versions.copies(dir)? {
        if let Some(of) = versions.copy_of(&copy)? {
            entries.push(entry_of(&copy, &of.descriptor, of.settled));
        }
    }
    Ok(entries)
}

/// The entry of copy `copy` that `descriptor` describes.
fn entry_of(copy: &Path, descriptor: &Descriptor, settled: bool) -> CopyEntry {
    CopyEntry {
        parent: descriptor.parent.clone(),
        copy: copy.to_path_buf(),
        checkpoint: Lsn(descriptor.checkpoint),
        branch: Lsn(descriptor.branch),
        timeline: descriptor.timeline,
        made: descriptor.wall,
        settled,
    }
}
