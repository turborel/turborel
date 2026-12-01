//! \[EXTENSION\] The backup a restore recovers from (RULES.md D1590). The
//! one `--backup` names is taken as it is, and to the records' end the
//! newest. To a position, a time or a restore point it is the newest on
//! the path of the timeline recovered along that is sure to reach the
//! target, its records all before it, as its manifest and the history it
//! holds record them. A backup stopped at or before a position or a
//! restore point's position is, and one ended at or before a time. A
//! restore point the newest backup's history does not note was made
//! after it, if at all, so the newest is taken. If none is sure, the
//! earliest on the path is taken, as no other can reach the target, and
//! its records and the archive's decide whether recovery meets it
//! (`backup/seed.rs`, D1591).

use std::path::Path;
use std::sync::Arc;

use super::assemble::assemble;
use super::chain::{backup_ids, chain_of, manifest_of};
use super::history::{entries_at, history_within};
use super::restore::RestoreOptions;
use crate::backup::BackupTarget;
use crate::backup::decide::{on_path, reaches};
use crate::backup::history::Entry;
use crate::backup::manifest::Manifest;
use crate::backup::object::Reading;
use crate::backup::seed::RecoveryTarget;
use crate::backup::timeline;
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::error::Result;
use crate::log::Lsn;

/// Where a backup's history is put together in memory to be read.
const HISTORY_COPY: &str = "history";

/// \[EXTENSION\] Why a restore took the backup it did (RULES.md D1590).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chosen {
    /// The one named by its id.
    Named,
    /// The newest, as the target is the records' end, or no backup is on
    /// the timeline's path.
    Newest,
    /// The newest that ended before the target, as its manifest and the
    /// history record it.
    Before,
    /// The newest, as its history notes no restore point of the name, so
    /// one made after it if at all.
    Unnoted,
    /// The earliest on the timeline's path, as none ended before the
    /// target. Its records and the archive's decide whether it is met.
    Earliest,
}

impl Chosen {
    /// Why, in words, as `turboreld --restore` tells it.
    pub fn why(self) -> &'static str {
        match self {
            Chosen::Named => "the backup named",
            Chosen::Newest => "the newest backup",
            Chosen::Before => "the newest backup that ended before the target",
            Chosen::Unnoted => "the newest backup, whose history notes no restore point of the name",
            Chosen::Earliest => "the earliest backup, as none ended before the target",
        }
    }
}

/// The backup a restore takes, as the module says.
pub(super) struct Choice {
    /// Its chain, the backup first.
    pub(super) chain: Vec<Manifest>,
    /// Why it was taken.
    pub(super) chosen: Chosen,
    /// The timeline recovered along.
    pub(super) along: u32,
}

/// The backup of `target` a restore as `options` say takes, through
/// `archive`, read with `reading`, as the module says.
///
/// # Errors
///
/// SQLCODE -910 if there is no such backup, or none at all. SQLCODE -916
/// (SQLSTATE TBB01) if a manifest, a chain or a history is damaged. Else
/// as the targets fail.
pub(super) fn choose(
    target: &Arc<dyn BackupTarget>,
    (options, archive): (&RestoreOptions, Option<&Arc<dyn BackupTarget>>),
    reading: &Reading,
) -> Result<Choice> {
    let named = !options.backup.is_empty();
    if named || matches!(options.target, RecoveryTarget::End) {
        let chain = chain_of(target, &options.backup, reading)?;
        let along = options.timeline.or_else(|| chain.first().map(|m| m.timeline)).unwrap_or(timeline::FIRST_TIMELINE);
        return Ok(Choice { chain, chosen: if named { Chosen::Named } else { Chosen::Newest }, along });
    }
    by_target(target, (options, archive), reading)
}

/// `choose`'s work for a restore to a position, a time or a restore point
/// with no backup named.
fn by_target(
    target: &Arc<dyn BackupTarget>,
    (options, archive): (&RestoreOptions, Option<&Arc<dyn BackupTarget>>),
    reading: &Reading,
) -> Result<Choice> {
    let newest = manifest_of(target, "", reading)?;
    let along = options.timeline.unwrap_or(newest.timeline);
    let ancestry = archive.map(|a| timeline::ancestry(a, along, reading)).transpose()?.unwrap_or_default();
    // The restore point's position, once read from the history of the
    // newest backup on the path.
    let mut point: Option<Option<Lsn>> = None;
    let mut earliest = None;
    for id in backup_ids(&**target)?.iter().rev() {
        let m = if *id == newest.id { newest.clone() } else { manifest_of(target, id, reading)? };
        if !on_path((m.timeline, m.stop), along, &ancestry) {
            continue;
        }
        let at = if let Some(at) = point {
            at
        } else {
            let at = noted(target, &m, &options.target, reading)?;
            point = Some(at);
            at
        };
        if reaches(&options.target, (m.stop, m.ended), at) {
            let chosen = if unnoted(&options.target, at) { Chosen::Unnoted } else { Chosen::Before };
            return Ok(Choice { chain: chain_of(target, id, reading)?, chosen, along });
        }
        earliest = Some(m.id);
    }
    let (id, chosen) = earliest.map_or((newest.id, Chosen::Newest), |id| (id, Chosen::Earliest));
    Ok(Choice { chain: chain_of(target, &id, reading)?, chosen, along })
}

/// Whether `target` is a restore point the history notes nowhere, `at`
/// none.
fn unnoted(target: &RecoveryTarget, at: Option<Lsn>) -> bool {
    match target {
        RecoveryTarget::Point(_) => at.is_none(),
        RecoveryTarget::End | RecoveryTarget::Position(_) | RecoveryTarget::Time(_) => false,
    }
}

/// The position of the restore point `stop` names, as the history backup
/// `m` of `target` holds notes it. None for another target, or if the
/// history notes none of the name.
///
/// # Errors
///
/// As `chain_of`, and SQLCODE -916 (SQLSTATE TBB01) if the history is
/// damaged.
fn noted(target: &Arc<dyn BackupTarget>, m: &Manifest, stop: &RecoveryTarget, reading: &Reading) -> Result<Option<Lsn>> {
    let RecoveryTarget::Point(name) = stop else { return Ok(None) };
    let within = history_within();
    let Some(file) = m.files.iter().find(|f| f.within == within) else { return Ok(None) };
    let chain = chain_of(target, &m.id, reading)?;
    // The history is small, a block an entry, so it is read in memory.
    let memory = MemoryFileSystem::new();
    let fs: &dyn FileSystem = &memory;
    let path = Path::new(HISTORY_COPY);
    assemble(target, (&chain, file), (fs, path), reading)?;
    let entries = entries_at(fs, path, reading)?;
    Ok(entries.iter().find_map(|entry| match entry {
        Entry::Point { name: made, position, .. } => (made == name).then_some(*position),
        Entry::Backup(_) | Entry::Archived(_) | Entry::Removed(_) | Entry::Restored { .. } => None,
    }))
}
