//! \[EXTENSION\] A page node's seed settings emptied once their seed is
//! done (RULES.md D3980). The seed settings (`cluster/seeding.rs`) apply
//! to every range made new while they are set, so a range made new later
//! would be restored from the same backup. The page node therefore empties
//! them itself, by the path `SET DATABASE ... = DEFAULT` takes, once every
//! range it took on under them is open, and tells it as the event
//! `Event::SeedSettingsEmptied`, naming the ranges seeded. A range made new
//! after that is made empty.
//!
//! The seed settings are the node's, given by `--set` or the configuration
//! file and kept nowhere (RULES.md D57), so a start would give them again.
//! The node keeps a record of its seed in its directory (`records`),
//! one line: SEEDING or SEEDED, the seed's fingerprint, and the ranges
//! seeded under it by commas. The fingerprint is XXH3-64 of the seed's
//! backup, archive and target, so no location is written beside the
//! node's settings. Each write goes to a staged file, synced, which then
//! takes the record's place and has its directory synced, so a crash
//! leaves the record before or the record after.
//!
//! - Before a range's seed begins, the record says SEEDING of its seed
//!   and names the range, with those it named already of the same seed.
//!   No seed runs without it.
//! - Each tick the node's watch looks at the ranges kept under the seed
//!   the settings now name. Once every one is open, and the record says
//!   SEEDING of that seed, it empties the settings, tells the event, and
//!   records SEEDED.
//! - A node started with settings naming the seed its record says SEEDED
//!   empties them before it takes on any range, and tells the same event.
//!
//! A crash while a range is seeded leaves its seed's path in the store
//! (`seeding_path`) and the record SEEDING. Started again under the same
//! settings, the node undoes the seed cut short, seeds the range anew
//! (RULES.md D3600), and empties the settings only once it is open. A
//! crash after a range is renamed into place, or after the emptying and
//! before SEEDED is recorded, leaves SEEDING too, so the next start
//! empties them once its ranges are open, none seeded twice.
//!
//! The seed settings set again while the node runs are a new seed. The
//! record says SEEDED of it until a range made new under it begins its
//! seed and records SEEDING afresh, so the ranges seeded before do not
//! empty it again.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use turborel::backup::seed::RecoveryTarget;
use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::disk::io::{Durability, FileSystem, OpenMode, OsFileSystem};
use turborel::error::{Code, Result, SqlError};
use turborel::hash::xxhash::xxh3_64;
use turborel::settings::Source;

use super::super::logs::GROUPS_DIR;
use super::{PagesConfig, Range, RangeSeed, Ranges};
use crate::settings::cluster::{SEED_ARCHIVE, SEED_BACKUP, SEED_UNTIL_LSN, SEED_UNTIL_POINT, SEED_UNTIL_TIME};

/// \[EXTENSION\] The record's name in the node's records (`records`).
const RECORD: &str = "seed";
/// \[DESIGN\] The name the record is written at before it takes the
/// record's place.
const STAGED: &str = "seed.new";
/// \[EXTENSION\] A record's first word while its seed runs.
const SEEDING: &str = "SEEDING";
/// \[EXTENSION\] A record's first word once its seed is done and the
/// settings emptied.
const SEEDED: &str = "SEEDED";
/// The seed settings, emptied together.
const SETTINGS: [&str; 5] = [SEED_BACKUP, SEED_ARCHIVE, SEED_UNTIL_TIME, SEED_UNTIL_LSN, SEED_UNTIL_POINT];

/// \[EXTENSION\] The directory of the records of a page node kept in
/// `dir`, its seed's and its drops' (`drops.rs`), beside its default
/// store (`store_of`).
pub fn records(dir: &Path) -> PathBuf {
    dir.join(GROUPS_DIR)
}

/// What a record says: whether its seed is done, the seed's fingerprint,
/// and the ranges seeded under it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    done: bool,
    seed: u64,
    ranges: BTreeSet<u64>,
}

impl Recorded {
    /// Its line.
    fn text(&self) -> String {
        let ranges: Vec<String> = self.ranges.iter().map(u64::to_string).collect();
        format!("{} {:016x} {}\n", if self.done { SEEDED } else { SEEDING }, self.seed, ranges.join(","))
    }

    /// The record `text` writes, if it writes one.
    fn parse(text: &str) -> Option<Recorded> {
        let mut words = text.split_whitespace();
        let done = match words.next()? {
            SEEDED => true,
            SEEDING => false,
            _ => return None,
        };
        let seed = u64::from_str_radix(words.next()?, 16).ok()?;
        let named = words.next().unwrap_or_default().split(',').filter(|r| !r.is_empty());
        let ranges = named.map(|r| r.parse().ok()).collect::<Option<BTreeSet<u64>>>()?;
        words.next().is_none().then_some(Recorded { done, seed, ranges })
    }
}

/// An error of the seed's record.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3980: {why}"))
}

/// The record at `path` not one (SQLCODE -916).
fn malformed(path: &Path) -> SqlError {
    let shown = path.display();
    SqlError::new(
        Code::Corrupt,
        format!("[EXTENSION] RULES.md D3980: {shown} is no seed's record; removed, the seed settings are taken as new"),
    )
}

/// \[EXTENSION\] The fingerprint of `seed`, XXH3-64 of its backup, its
/// archive and its target, each field marked and its length given so no
/// two seeds write the same bytes.
fn fingerprint(seed: &RangeSeed) -> u64 {
    let mut bytes = Vec::new();
    let field = |into: &mut Vec<u8>, text: &str| {
        into.extend_from_slice(&u64::try_from(text.len()).unwrap_or(u64::MAX).to_le_bytes());
        into.extend_from_slice(text.as_bytes());
    };
    field(&mut bytes, &seed.backup);
    bytes.push(u8::from(seed.archive.is_some()));
    field(&mut bytes, seed.archive.as_deref().unwrap_or_default());
    match &seed.until {
        RecoveryTarget::End => bytes.push(0),
        RecoveryTarget::Position(at) => {
            bytes.push(1);
            bytes.extend_from_slice(&at.0.to_le_bytes());
        }
        RecoveryTarget::Time(micros) => {
            bytes.push(2);
            bytes.extend_from_slice(&micros.to_le_bytes());
        }
        RecoveryTarget::Point(name) => {
            bytes.push(3);
            field(&mut bytes, name);
        }
    }
    xxh3_64(&bytes)
}

/// The text of the record at `path`, if there is one, or `wrong` if it is
/// no text.
pub(super) fn read_text(path: &Path, wrong: fn(&Path) -> SqlError) -> Result<Option<String>> {
    let fs = OsFileSystem;
    if !fs.exists(path)? {
        return Ok(None);
    }
    let file = fs.open(path, OpenMode::ReadOnly)?;
    let mut bytes = vec![0; usize::try_from(file.size()?).map_err(|_| wrong(path))?];
    file.read_exact_at(&mut bytes, 0)?;
    String::from_utf8(bytes).map(Some).map_err(|_| wrong(path))
}

/// Writes `text` as the record at `path`, durably, through the staged file
/// `staged` beside it, as the module says.
pub(super) fn write_text(path: &Path, staged: &str, text: &str) -> Result<()> {
    let fs = OsFileSystem;
    let dir = path.parent().ok_or_else(|| refused("a record has no directory"))?;
    fs.create_dir_durably(dir)?;
    let staged = dir.join(staged);
    if fs.exists(&staged)? {
        fs.remove(&staged)?;
    }
    let file = fs.open(&staged, OpenMode::CreateNew)?;
    file.write_all_at(text.as_bytes(), 0)?;
    file.sync(Durability::Full)?;
    drop(file);
    fs.rename(&staged, path)?;
    fs.sync_dir(dir)
}

/// The seed's record of the node's `records`, if there is one.
fn read(records: &Path) -> Result<Option<Recorded>> {
    let path = records.join(RECORD);
    read_text(&path, malformed)?.map(|text| Recorded::parse(&text).ok_or_else(|| malformed(&path))).transpose()
}

/// Writes `recorded` as the seed's record of the node's `records`.
fn write(records: &Path, recorded: &Recorded) -> Result<()> {
    write_text(&records.join(RECORD), STAGED, &recorded.text())
}

/// Gives each seed setting of `db` set its default again, as `SET
/// DATABASE ... = DEFAULT` does.
fn emptied(db: &Database) -> Result<()> {
    let listed = db.settings()?;
    let set = |name: &str| listed.iter().any(|l| l.definition.name.eq_ignore_ascii_case(name) && l.source != Source::Default);
    SETTINGS.into_iter().filter(|name| set(name)).try_for_each(|name| db.reset_setting(name))
}

/// \[EXTENSION\] Empties the seed settings of the node's `db` as it starts
/// if its record says their seed was done, as the module says, and takes
/// the seed out of `config`, so no range it names is seeded.
///
/// # Errors
///
/// As the record cannot be read; SQLCODE -916 if it is no record.
pub(super) fn done_before(db: &Database, config: &mut PagesConfig) -> Result<()> {
    let (Some(path), Some(seed)) = (&config.records, &config.seed) else { return Ok(()) };
    let print = fingerprint(seed);
    let Some(recorded) = read(path)?.filter(|r| r.done && r.seed == print) else { return Ok(()) };
    config.seed = None;
    emptied(db)?;
    db.tell(&Event::SeedSettingsEmptied(recorded.ranges.into_iter().collect()));
    Ok(())
}

impl Ranges {
    /// Records that range `range` is seeded from `seed`, before its seed
    /// begins, as the module says.
    ///
    /// # Errors
    ///
    /// As the record cannot be read or written; SQLCODE -916 if it is no
    /// record.
    pub(super) fn seed_begins(&self, range: u64, seed: &RangeSeed) -> Result<()> {
        let Some(path) = &self.config.records else { return Ok(()) };
        let _alone = self.recording.lock().unwrap_or_else(PoisonError::into_inner);
        let print = fingerprint(seed);
        let mut ranges = read(path)?.filter(|r| !r.done && r.seed == print).map(|r| r.ranges).unwrap_or_default();
        if ranges.contains(&range) {
            return Ok(());
        }
        ranges.insert(range);
        write(path, &Recorded { done: false, seed: print, ranges })
    }

    /// \[EXTENSION\] Empties the seed settings of the node's `db` once the
    /// seed they name is done, as the module says. The record is not held
    /// while the settings are emptied, as that tells every plug-in
    /// (RULES.md R-ERR-4).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the seed settings are wrong (RULES.md D3608); as the
    /// record cannot be read or written, or a setting emptied.
    pub(super) fn settle_seed(&self, db: &Database) -> Result<()> {
        let Some(path) = &self.config.records else { return Ok(()) };
        let Some(seed) = super::super::seed_of(db)? else { return Ok(()) };
        let carrying: Vec<Arc<Range>> = self.all().into_iter().filter(|r| r.seed.as_ref() == Some(&seed)).collect();
        if carrying.is_empty() || carrying.iter().any(|r| r.open.get().is_none()) {
            return Ok(());
        }
        let print = fingerprint(&seed);
        let seeding = |r: &Recorded| !r.done && r.seed == print;
        let recorded = {
            let _alone = self.recording.lock().unwrap_or_else(PoisonError::into_inner);
            read(path)?.filter(seeding)
        };
        let Some(recorded) = recorded else { return Ok(()) };
        emptied(db)?;
        db.tell(&Event::SeedSettingsEmptied(recorded.ranges.iter().copied().collect()));
        let _alone = self.recording.lock().unwrap_or_else(PoisonError::into_inner);
        // A seed of other settings begun meanwhile keeps its own record.
        if read(path)?.is_some_and(|r| seeding(&r)) {
            write(path, &Recorded { done: true, ..recorded })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use turborel::log::Lsn;
    use turborel_test_support::Scratch;

    use super::*;

    /// A seed from `backup`, through the archive `dir:/a`, to `until`.
    fn seed(backup: &str, until: RecoveryTarget) -> RangeSeed {
        RangeSeed { backup: backup.to_owned(), archive: Some("dir:/a".to_owned()), until }
    }

    /// Verifies: [EXTENSION] RULES.md D3980. A record is one line, SEEDING
    /// or SEEDED, the fingerprint and the ranges, read back as written, and
    /// a line of anything else is no record. Written again, it replaces the
    /// record whole and leaves no staged file. Seeds differing in their
    /// backup, archive or target have different fingerprints, a field's
    /// end marked so two fields' text run together is told apart.
    #[test]
    fn a_seeds_record_reads_back_as_written() {
        let scratch = Scratch::new("pages-seed-record");
        let path = records(&scratch.path("node"));
        assert_eq!(read(&path).unwrap(), None, "no record yet");
        let seeding = Recorded { done: false, seed: 0xab, ranges: [5, 1].into() };
        write(&path, &seeding).unwrap();
        assert_eq!(std::fs::read_to_string(path.join(RECORD)).unwrap(), "SEEDING 00000000000000ab 1,5\n");
        assert_eq!(read(&path).unwrap(), Some(seeding.clone()));
        let seeded = Recorded { done: true, ..seeding };
        write(&path, &seeded).unwrap();
        assert_eq!(read(&path).unwrap(), Some(seeded));
        assert!(!path.join(STAGED).exists(), "no staged file left");
        for text in ["SEEDING", "DONE 00 1", "SEEDED zz 1", "SEEDED 00 1,x", "SEEDED 00 1 2", ""] {
            assert_eq!(Recorded::parse(text), None, "{text:?}");
        }
        std::fs::write(path.join(RECORD), "SEEDED").unwrap();
        assert_eq!(read(&path).unwrap_err().code, Code::Corrupt);
        let one = seed("dir:/b", RecoveryTarget::End);
        let others = [
            seed("dir:/c", RecoveryTarget::End),
            RangeSeed { archive: None, ..one.clone() },
            seed("dir:/b", RecoveryTarget::Point("FIVE".into())),
            seed("dir:/b", RecoveryTarget::Position(Lsn(7))),
            seed("dir:/b", RecoveryTarget::Time(7)),
            RangeSeed { backup: "dir:/bdir:/a".into(), archive: Some(String::new()), until: RecoveryTarget::End },
        ];
        for other in &others {
            assert_ne!(fingerprint(&one), fingerprint(other), "{other:?}");
        }
        assert_eq!(fingerprint(&one), fingerprint(&one.clone()));
    }
}
