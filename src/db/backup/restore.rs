//! \[EXTENSION\] A restore (RULES.md D162, D164, D165). It is offline, into
//! a directory not there yet. The backup is chosen (`choose.rs`, D1590),
//! and its records, then the archive's along the timeline's history, are
//! read through once to the recovery target (D1593). So a target not met
//! is refused before any work, and the new timeline is claimed, its
//! history written to the archive, knowing where it branches (D1592). With
//! no archive named it is claimed as the database first archives (D1597).
//! Then
//! the backup's chain is read, and its files are made in a staging
//! directory beside the one asked for (`STAGING`). The newest backup's
//! image is recorded as the catalog. Then the database is opened there
//! through a seeded log (`backup/seeded.rs`). That log is the records read
//! before, then a new file log. Recovery replays them as after a crash. A
//! checkpoint lets the seed go, and the database is closed and its
//! directory renamed to the one asked for. A crash meanwhile leaves the
//! staging directory alone, which no database opens, and which a restore
//! run again removes. A restore into a store makes the database in place
//! instead, its space marked until it is whole (`restore/into_store.rs`,
//! RULES.md D3591).

mod into_store;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::assemble::assemble;
use super::choose::{Choice, Chosen, choose};
use crate::backup::decide::before_start;
use crate::backup::history::{Entry, began};
use crate::backup::manifest::Manifest;
use crate::backup::object::{ObjectIn, Reading};
use crate::backup::seed::{Reached, RecoveryTarget, Seed, SeedPart};
use crate::backup::seeded::SeededLogs;
use crate::backup::timeline::{self, Ancestry, Lineage};
use crate::backup::{BackupTarget, IMAGE, LOG, backup_prefix};
use crate::db::formats::FileFormats;
use crate::db::image::Image;
use crate::db::{Database, MEMBER, OpenOptions, STANDALONE, StorePlace, api, record_member_file};
use crate::disk::io::FileSystem;
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::{FileLogOptions, Log, Lsn, MemoryLog};

/// \[EXTENSION\] The suffix of a restore's staging directory.
pub const STAGING: &str = ".restoring";

/// \[EXTENSION\] What a restore is asked to do.
#[derive(Debug, Clone)]
pub struct RestoreOptions {
    /// The directory to restore into, not there yet.
    pub dir: PathBuf,
    /// The backup's target's location.
    pub location: String,
    /// The backup's id, or empty for the one `choose.rs` chooses.
    pub backup: String,
    /// The archive's location, if records past the backup are replayed.
    pub archive: Option<String>,
    /// Where recovery stops.
    pub target: RecoveryTarget,
    /// The timeline recovered along, if not the backup's.
    pub timeline: Option<u32>,
}

/// \[EXTENSION\] What a restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// The backup restored.
    pub backup: String,
    /// Why it was chosen (RULES.md D1590).
    pub chosen: Chosen,
    /// The timeline the restored database begins.
    pub timeline: u32,
    /// The last record replayed.
    pub last: Lsn,
    /// The records replayed.
    pub records: u64,
}

/// The staging directory of `dir`.
pub(super) fn staging(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(STAGING);
    PathBuf::from(name)
}

/// Where a file named `within` goes under `dir`.
pub(super) fn place_of(dir: &Path, within: &str) -> PathBuf {
    within.split('/').fold(dir.to_path_buf(), |path, part| path.join(part))
}

/// The objects of records on the path from backup `newest` to timeline
/// `timeline`'s end in `archive`, and the highest position any holds.
pub(super) fn seed_parts(
    target: &Arc<dyn BackupTarget>,
    newest: &Manifest,
    archive: Option<&Arc<dyn BackupTarget>>,
    (timeline, reading): (u32, &Reading),
) -> Result<(Vec<SeedPart>, Ancestry, Lsn)> {
    let mut parts = vec![SeedPart { target: Arc::clone(target), object: format!("{}{LOG}", backup_prefix(&newest.id)), upto: None }];
    let mut highest = newest.stop;
    let Some(archive) = archive else { return Ok((parts, Vec::new(), highest)) };
    let ancestry = timeline::ancestry(archive, timeline, reading)?;
    let path = ancestry.iter().map(|&(t, branch)| (t, Some(branch))).chain([(timeline, None)]);
    for (t, upto) in path {
        for segment in timeline::segments(&**archive, t)? {
            if segment.last < newest.stop {
                continue;
            }
            highest = highest.max(segment.last);
            parts.push(SeedPart { target: Arc::clone(archive), object: segment.name, upto });
        }
    }
    Ok((parts, ancestry, highest))
}

/// What a restore does, known before its work (`Database::planned`).
struct Planned {
    /// The backup's chain, the backup first.
    chain: Vec<Manifest>,
    /// Why the backup was chosen.
    chosen: Chosen,
    /// The records recovery reads.
    seed: Arc<Seed>,
    /// The highest position they hold.
    highest: Lsn,
    /// How far they go, as read before.
    scanned: Reached,
    /// The timeline recovered along.
    along: u32,
    /// The timeline the restored database begins, claimed in the archive
    /// if one is named.
    timeline: u32,
    /// Its lineage as claimed in the archive, none with no archive named.
    claimed: Option<Lineage>,
}

/// The refusal of a target not met.
fn not_reached(target: &RecoveryTarget) -> SqlError {
    SqlError::new(
        Code::Api,
        format!(
            "[EXTENSION] RULES.md D164, D1591: the recovery target {target:?} is not among the records the backup and the archive hold, from the backup's end on"
        ),
    )
    .with_state(SqlState::RECOVERY_TARGET_NOT_REACHED)
}

/// \[EXTENSION\] The records a restore wrote of its own, each with its
/// position (RULES.md D3600).
pub type KeptRecords = Vec<(Lsn, Vec<u8>)>;

impl Database {
    /// \[EXTENSION\] Restores a backup into `options.dir`, recovering it to
    /// `options.target` (RULES.md D164), as the module says. This database,
    /// given the plug-ins, encodings and keys the backup's was, recovers the
    /// files and is closed after. The directory is then opened again as any
    /// is.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if this database holds files or a log already, the
    /// directory is there, a database of the store STORAGE.STORE names
    /// among them, or there is no such backup. SQLCODE -910
    /// (SQLSTATE TBB02) if the target is not met, or lies before the
    /// backup's own records. SQLCODE -916 (SQLSTATE
    /// TBB01) if an object is damaged. Else as the target or recovery
    /// fails.
    pub fn restore(&self, options: &RestoreOptions) -> Result<RestoreReport> {
        self.restore_into(options, None).map(|(report, _)| report)
    }

    /// \[EXTENSION\] Restores as `restore` does, into `options.dir` of
    /// `fs`, the records the restore itself writes after the backup's and
    /// the archive's kept in memory, numbered one by one past them, and
    /// returned, each at its position (RULES.md D3600). So a program that
    /// keeps the database's log elsewhere, as a cluster's range is kept,
    /// gives it those records, and the database opened from that log
    /// recovers from its last checkpoint as it would from its own log. Its
    /// directory is recorded a member's, as it follows that log (RULES.md
    /// D3670).
    ///
    /// # Errors
    ///
    /// As `restore`.
    pub fn restore_kept(&self, fs: &Arc<dyn FileSystem>, options: &RestoreOptions) -> Result<(RestoreReport, KeptRecords)> {
        let (report, kept) = self.restore_into(options, Some(fs))?;
        let records = kept.map(|log| log.read_from(Lsn(0)).collect::<Result<Vec<_>>>()).transpose()?;
        Ok((report, records.unwrap_or_default()))
    }

    /// The work of `restore` and `restore_kept`, into `options.dir` of the
    /// database's file system, or of `onto` with its records kept.
    fn restore_into(
        &self,
        options: &RestoreOptions,
        onto: Option<&Arc<dyn FileSystem>>,
    ) -> Result<(RestoreReport, Option<Arc<MemoryLog>>)> {
        if crate::backup::decide::restore_refused((self.files()?.is_some(), self.log_storage_set()?.is_some())) {
            return Err(api("[EXTENSION] RULES.md D162: a restore opens a database of nothing yet, with no log storage of its own"));
        }
        // A host plug-in's archive and file system are reached before any
        // database opens.
        self.start_host_plugins()?;
        let fs = match onto {
            Some(fs) => Arc::clone(fs),
            None => self.file_system()?,
        };
        if let Some(versions) = fs.versions() {
            return self.restore_into_store(options, (&fs, versions), onto.is_some());
        }
        if fs.exists(&options.dir)? {
            return Err(api(format!(
                "[EXTENSION] RULES.md D162: {} is there already, and a restore makes a directory anew",
                options.dir.display()
            )));
        }
        let staged = staging(&options.dir);
        if fs.exists(&staged)? {
            fs.remove_tree(&staged)?;
        }
        let restored = self.restore_staged(options, &fs, &staged, onto.is_some());
        if restored.is_err() {
            // The failure is what is reported; what was staged goes.
            let _ = self.close_made();
            let _ = fs.remove_tree(&staged);
        }
        let report = restored?;
        fs.rename(&staged, &options.dir)?;
        options.dir.parent().filter(|p| !p.as_os_str().is_empty()).map_or(Ok(()), |p| fs.sync_dir(p))?;
        Ok(report)
    }

    /// The work of `restore`, into `staged` of `fs`, its own records kept in
    /// memory if `keep` says, and else in a file log there.
    fn restore_staged(
        &self,
        options: &RestoreOptions,
        fs: &Arc<dyn FileSystem>,
        staged: &Path,
        keep: bool,
    ) -> Result<(RestoreReport, Option<Arc<MemoryLog>>)> {
        let target = self.open_target(&options.location)?;
        let (_, reading) = self.object_formats()?;
        let archive = options.archive.as_deref().map(|l| self.open_target(l)).transpose()?;
        let Planned { chain, chosen, seed, highest, scanned, along, timeline, claimed } =
            self.planned(options, &target, archive.as_ref())?;
        let newest = chain.first().ok_or_else(|| api("[EXTENSION] a backup's chain holds the backup"))?.clone();
        fs.create_dir_durably(staged)?;
        // [EXTENSION] RULES.md D3670. A restored database is kept by no
        // group, and its directory says so before it holds anything.
        record_member_file(&**fs, staged, STANDALONE)?;
        for file in &newest.files {
            assemble(&target, (&chain, file), (&**fs, &place_of(staged, &file.within)), &reading)?;
        }
        let image = ObjectIn::only(&target, &format!("{}{IMAGE}", backup_prefix(&newest.id)), &reading)?;
        self.record_restored_image(fs, staged, &image)?;
        let kept = keep.then(|| Arc::new(MemoryLog::after(highest)));
        let logs = match &kept {
            Some(log) => SeededLogs::onto(Arc::clone(&seed), Arc::<MemoryLog>::clone(log)),
            None => SeededLogs::new(Arc::clone(&seed), highest, FileLogOptions::default()),
        };
        self.set_log_storage(Box::new(logs))?;
        self.open_files(fs, staged, &OpenOptions::default())?;
        let reached = seed.reached()?;
        if !reached.met {
            return Err(not_reached(&options.target));
        }
        if reached.last != scanned.last {
            return Err(api(format!(
                "[EXTENSION] RULES.md D1593: recovery replayed through {}, not through {} as its records were read before",
                reached.last.0, scanned.last.0
            )));
        }
        let wall = self.snapshot()?.clock.now();
        // With no archive named, the lineage the backup's own history gives
        // its timeline is followed, so the restored database claims its
        // timeline as it first archives (RULES.md D1597, D1598). It is recorded
        // before the timeline is taken, so no archiving goes unclaimed.
        let lineage = match claimed {
            Some(lineage) => lineage,
            None => Lineage::after(self.own_ancestry(along)?, (along, reached.last), wall),
        };
        self.record_history(Entry::Restored { location: target.location(), id: newest.id.clone(), timeline, branch: reached.last, wall })?;
        self.begin_timeline(timeline, lineage)?;
        self.checkpoint()?;
        // [EXTENSION] RULES.md D3670. One whose records are kept for a log
        // elsewhere is a cluster range's, which follows its group's log, so
        // it is recorded a member's once its own opening, alone, is done
        // and while the store still holds it (D3600).
        keep.then(|| record_member_file(&**fs, staged, MEMBER)).transpose()?;
        self.close_made()?;
        Ok((RestoreReport { backup: newest.id, chosen, timeline, last: reached.last, records: reached.records }, kept))
    }

    /// What a restore as `options` say does, from `target` through
    /// `archive`, known before any work. The backup is chosen, its records
    /// and the archive's read through to the target, and the timeline it
    /// begins claimed (RULES.md D1590 to D1593).
    ///
    /// # Errors
    ///
    /// As `choose` and `next_timeline`. SQLCODE -910 (SQLSTATE TBB02) if
    /// the target lies before the backup began, or is not met.
    fn planned(
        &self,
        options: &RestoreOptions,
        target: &Arc<dyn BackupTarget>,
        archive: Option<&Arc<dyn BackupTarget>>,
    ) -> Result<Planned> {
        let (_, reading) = self.object_formats()?;
        let Choice { chain, chosen, along } = choose(target, (options, archive), &reading)?;
        let newest = chain.first().ok_or_else(|| api("[EXTENSION] a backup's chain holds the backup"))?;
        if before_start(&options.target, newest.started) {
            return Err(not_reached(&options.target));
        }
        let (parts, ancestry, highest) = seed_parts(target, newest, archive, (along, &reading))?;
        let seed = Arc::new(Seed::new(parts, reading, options.target.clone()));
        let scanned = Seed::scan(&seed)?;
        if !scanned.met {
            return Err(not_reached(&options.target));
        }
        // Claimed before the work, so a restore whose number another took
        // has done none (RULES.md D1592).
        let lineage = Lineage::after(ancestry, (along, scanned.last), self.snapshot()?.clock.now());
        let timeline = self.next_timeline(archive, (along, &lineage))?;
        let claimed = archive.map(|_| lineage);
        Ok(Planned { chain, chosen, seed, highest, scanned, along, timeline, claimed })
    }

    /// Records `image` as the catalog of the database in `dir` of `fs`, in
    /// the formats its settings name, and returns those.
    pub(super) fn record_restored_image(&self, fs: &Arc<dyn FileSystem>, dir: &Path, image: &[u8]) -> Result<FileFormats> {
        let st = self.snapshot()?;
        let decoded = Image::decode(image, &st.types)?;
        let recorded = |name: &str| decoded.snapshot.setting(name).cloned();
        let values = st.recorded(&recorded)?;
        let formats = st.layout(&values)?.formats;
        let catalog = self.catalog_storage()?.create(&StorePlace::new(fs, dir, &formats))?;
        catalog.record(image, st.compact_after())?;
        Ok(formats)
    }

    /// The timeline a restore or a copy begins after `timeline`. With an
    /// archive it is past every one the archive has, claimed by writing its
    /// history there, of `lineage` (RULES.md D1592). With none it is past
    /// `timeline`, and claimed as the database first archives (D1597).
    pub(super) fn next_timeline(&self, archive: Option<&Arc<dyn BackupTarget>>, (timeline, lineage): (u32, &Lineage)) -> Result<u32> {
        let Some(archive) = archive else { return Ok(timeline.saturating_add(1)) };
        let (writing, _) = self.backup_formats()?;
        timeline::claim(&**archive, (timeline, lineage), &writing)
    }

    /// The ancestry of `timeline` as this database's history says it began
    /// (RULES.md D1598), none for the first timeline or one it never saw
    /// begin.
    pub(super) fn own_ancestry(&self, timeline: u32) -> Result<Ancestry> {
        Ok(began(&self.backup_history()?, timeline).map(|l| l.ancestors).unwrap_or_default())
    }
}
