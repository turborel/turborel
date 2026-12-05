//! \[EXTENSION\] A replica group's new member seeded from a backup and the
//! archive (RULES.md D1492), so it joins holding most of the group's state
//! and takes no copy of the primary's files. It is offline, into a
//! directory not there yet, as a restore is (`restore.rs`). The newest
//! backup's chain is assembled in a staging directory beside the one asked
//! for, and its image recorded as the catalog. No new timeline is begun and
//! nothing is replayed, as the member's history is the group's.
//!
//! The backup's records, then the archive's along its timeline, are handed
//! to the replica's journal (`SeedJournal`), unbroken from the backup's
//! first. The archive stops at its first gap, as what follows comes from
//! the group. The staging directory is then renamed to the one asked for.
//! Opened, the database recovers through the records as after a crash, and
//! its replica recovers from the group, checking the records it holds
//! against the group's log (D1493). A crash meanwhile leaves the staging
//! directory alone, which a seed run again removes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::assemble::assemble;
use super::chain::chain_of;
use super::restore::{place_of, seed_parts, staging};
use crate::backup::object::ObjectIn;
use crate::backup::seed::{RecoveryTarget, Seed, SeedRecords};
use crate::backup::{IMAGE, backup_prefix, damaged};
use crate::db::{Database, MEMBER, StorePlace, api, record_member_file};
use crate::disk::io::FileSystem;
use crate::error::Result;
use crate::log::Lsn;

/// \[EXTENSION\] What a seed is asked to do.
#[derive(Debug, Clone)]
pub struct SeedOptions {
    /// The member's directory, not there yet.
    pub dir: PathBuf,
    /// The location of the target holding the backup, its newest taken.
    pub location: String,
    /// The archive's location, if its records past the backup are taken.
    pub archive: Option<String>,
}

/// \[EXTENSION\] What a seed did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedReport {
    /// The backup seeded from.
    pub backup: String,
    /// The last record handed to the journal, through which the database
    /// holds the log once opened.
    pub last: Lsn,
    /// The records handed to it.
    pub records: u64,
    /// The first position past a gap in the archive, if it had one.
    pub gap: Option<Lsn>,
}

/// \[EXTENSION\] Where a seed's records go, the journal of a replica's
/// log storage, in the directory `place` names.
pub trait SeedJournal {
    /// Writes `records`, in order and each the one after the last, as the
    /// journal's records committed and given the database, and makes them
    /// durable.
    ///
    /// # Errors
    ///
    /// The first error of `records`, or the journal's.
    fn write(&self, place: &StorePlace<'_>, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<()>;
}

/// A seed's records, unbroken from the first. It ends before a gap.
struct Unbroken {
    records: SeedRecords,
    next: Lsn,
    count: u64,
    gap: Option<Lsn>,
}

impl Iterator for Unbroken {
    type Item = Result<(Lsn, Vec<u8>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.gap.is_some() {
            return None;
        }
        let (at, bytes) = match self.records.next()? {
            Ok(found) => found,
            Err(e) => return Some(Err(e)),
        };
        if at != self.next {
            self.gap = Some(at);
            return None;
        }
        self.next = Lsn(at.0.saturating_add(1));
        self.count = self.count.saturating_add(1);
        Some(Ok((at, bytes)))
    }
}

impl Database {
    /// \[EXTENSION\] Seeds a replica group's new member in `options.dir`
    /// from the newest backup at `options.location` and the archive, as the
    /// module says (RULES.md D1492). This database, given the plug-ins,
    /// encodings and keys the backup's was, opens nothing. The directory is
    /// then opened as the member's.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if this database holds files already, the directory is
    /// there, or the target holds no backup. SQLCODE -916 (SQLSTATE TBB01)
    /// if an object is damaged, or the backup's own records are broken.
    /// Else as the target or the journal fails.
    pub fn seed_member(&self, options: &SeedOptions, journal: &dyn SeedJournal) -> Result<SeedReport> {
        if self.files()?.is_some() {
            return Err(api("[EXTENSION] RULES.md D1492: a member is seeded by a database of nothing yet"));
        }
        self.start_host_plugins()?;
        let fs = self.file_system()?;
        if fs.exists(&options.dir)? {
            return Err(api(format!(
                "[EXTENSION] RULES.md D1492: {} is there already, and a seed makes a directory anew",
                options.dir.display()
            )));
        }
        let staged = staging(&options.dir);
        if fs.exists(&staged)? {
            fs.remove_tree(&staged)?;
        }
        let seeded = self.seed_staged(options, &fs, &staged, journal);
        if seeded.is_err() {
            // The failure is what is reported; what was staged goes.
            let _ = fs.remove_tree(&staged);
        }
        let report = seeded?;
        fs.rename(&staged, &options.dir)?;
        options.dir.parent().filter(|p| !p.as_os_str().is_empty()).map_or(Ok(()), |p| fs.sync_dir(p))?;
        Ok(report)
    }

    /// The work of `seed_member`, into `staged` of `fs`.
    fn seed_staged(&self, options: &SeedOptions, fs: &Arc<dyn FileSystem>, staged: &Path, journal: &dyn SeedJournal) -> Result<SeedReport> {
        let target = self.open_target(&options.location)?;
        let (_, reading) = self.object_formats()?;
        let chain = chain_of(&target, "", &reading)?;
        let newest = chain.first().ok_or_else(|| api("[EXTENSION] a backup's chain holds the backup"))?.clone();
        fs.create_dir_durably(staged)?;
        // [EXTENSION] RULES.md D3670. The directory is a member's before it
        // holds anything.
        record_member_file(&**fs, staged, MEMBER)?;
        for file in &newest.files {
            assemble(&target, (&chain, file), (&**fs, &place_of(staged, &file.within)), &reading)?;
        }
        let image = ObjectIn::only(&target, &format!("{}{IMAGE}", backup_prefix(&newest.id)), &reading)?;
        let formats = self.record_restored_image(fs, staged, &image)?;
        let archive = options.archive.as_deref().map(|l| self.open_target(l)).transpose()?;
        let (parts, _, _) = seed_parts(&target, &newest, archive.as_ref(), (newest.timeline, &reading))?;
        let seed = Arc::new(Seed::new(parts, reading, RecoveryTarget::End));
        let mut records = Unbroken { records: SeedRecords::new(seed, newest.from), next: newest.from, count: 0, gap: None };
        journal.write(&StorePlace::new(fs, staged, &formats), &mut records)?;
        // The backup's files are whole with its own records alone, so a
        // gap before its stop is damage, not an archive's end.
        if records.next < newest.stop {
            return Err(damaged(&newest.id, &format!("its records end at {} before its stop {}", records.next.0, newest.stop.0)));
        }
        let last = Lsn(records.next.0.saturating_sub(1));
        Ok(SeedReport { backup: newest.id, last, records: records.count, gap: records.gap })
    }
}
