//! A replica group's new member seeded from a backup and the archive
//! (RULES.md D1492). The newest backup's files are made in the member's
//! directory, and its records, then the archive's, are handed to the
//! replica's journal unbroken from the backup's first, stopping at a gap
//! in the archive. A seed is refused into a directory there already, by a
//! database open, and from a target holding no backup. The source logs as
//! a group's log does, its records numbered one by one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use turborel::clock::FixedClock;
use turborel::db::backup::{BackupOptions, SeedJournal, SeedOptions, SeedReport};
use turborel::db::{Database, LogStorage, MEMBER_FILE, OpenOptions, OpenedLog, StorePlace};
use turborel::error::{Code, Result};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel::value::Value;

use crate::backups::{base, dir_target};
use crate::common::{Scratch, number, os};

/// A journal that keeps the records handed to it, and the directory.
#[derive(Default)]
struct Kept(Mutex<(Vec<Lsn>, Option<PathBuf>)>);

impl SeedJournal for Kept {
    fn write(&self, place: &StorePlace<'_>, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<()> {
        let mut kept = self.0.lock().unwrap();
        kept.1 = Some(place.dir.to_path_buf());
        for record in records {
            kept.0.push(record?.0);
        }
        Ok(())
    }
}

/// A log storage giving one log in memory, whose records are numbered one
/// by one, as a group's log numbers them (RULES.md D1492).
struct Numbered(Arc<MemoryLog>);

impl LogStorage for Numbered {
    fn name(&self) -> &'static str {
        "numbered"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        Ok(Some(OpenedLog { log: Arc::clone(&self.0) as Arc<dyn Log>, cut: 0_u64 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        Ok(Arc::clone(&self.0) as Arc<dyn Log>)
    }
}

/// A database in `dir` logging as a group does and archiving to
/// `archive`, its jobs run when asked, holding schema APP and 20 rows, and
/// the backup taken of it to `backups`, whose stop is returned.
fn source(dir: &Path, (archive, backups): (&str, &str)) -> (Database, Lsn) {
    let db = Database::new();
    db.set_clock(Arc::new(FixedClock::at(1_000)) as Arc<dyn turborel::clock::Clock>).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_log_storage(Box::new(Numbered(Arc::new(MemoryLog::new())))).unwrap();
    db.open_files(&os(), dir, &OpenOptions::default()).unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    base(&db, 20);
    let report = db.backup(&BackupOptions { location: backups.to_owned(), ..BackupOptions::default() }).unwrap();
    (db, report.stop)
}

/// Commits rows `from` to `to` of APP.T, then archives the log.
fn archived(db: &Database, (from, to): (i64, i64)) {
    let s = db.session("APP");
    for k in from..to {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'w{k}')")).unwrap();
    }
    s.run("COMMIT").unwrap();
    db.archive_now().unwrap();
}

/// Seeds `dir` from `backups` and `archive` by a fresh database.
fn seed(dir: &Path, (backups, archive): (&str, &str), journal: &Kept) -> Result<SeedReport> {
    let options = SeedOptions { dir: dir.to_path_buf(), location: backups.to_owned(), archive: Some(archive.to_owned()) };
    Database::new().seed_member(&options, journal)
}

/// The archive's segment files under `root`, in order.
fn segments(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> =
        walk(root).into_iter().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains('-'))).collect();
    found.sort();
    found
}

/// Every file under `dir`.
fn walk(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().flat_map(|e| if e.path().is_dir() { walk(&e.path()) } else { vec![e.path()] }).collect())
        .unwrap_or_default()
}

/// Verifies: [EXTENSION] RULES.md D1492. A member is seeded from the newest
/// backup and the archive past it. The records handed to its journal run
/// unbroken from the backup's first through the last archived, past the
/// backup's stop, and the report names the backup and the last record. The
/// files are made in the member's directory, the staging directory gone.
/// The directory records itself a member's (RULES.md D3670), though the
/// backup's database recorded itself kept alone, as a backup carries no
/// member file.
#[test]
fn a_member_is_seeded_from_a_backup_and_the_archive() {
    let scratch = Scratch::new("seed-member");
    let (archive, backups) = (dir_target(&scratch.path("archive")), dir_target(&scratch.path("backups")));
    let (db, stop) = source(&scratch.path("src"), (&archive, &backups));
    archived(&db, (100, 140));
    let journal = Kept::default();
    let member = scratch.path("member");
    let report = seed(&member, (&backups, &archive), &journal).unwrap();
    let (positions, place) = journal.0.lock().unwrap().clone();
    assert!(positions.windows(2).all(|w| w[1].0 == w[0].0 + 1), "unbroken: {positions:?}");
    assert_eq!((report.last, report.records, report.gap), (*positions.last().unwrap(), positions.len() as u64, None));
    assert!(report.last >= stop, "past the backup's stop {stop:?}: {report:?}");
    assert!(report.backup.starts_with('B'), "{report:?}");
    assert!(place.is_some_and(|p| p.ends_with("member.restoring")), "written while staged");
    assert!(!walk(&member).is_empty() && !scratch.path("member.restoring").exists());
    assert_eq!(std::fs::read_to_string(scratch.path("src").join(MEMBER_FILE)).unwrap(), "standalone\n");
    assert_eq!(std::fs::read_to_string(member.join(MEMBER_FILE)).unwrap(), "member\n");
}

/// Verifies: [EXTENSION] RULES.md D1492. An archive missing the segment
/// after the backup has a gap. The seed takes the backup's records and
/// stops there, reporting the first position past the gap, and the member
/// takes the rest from the group. A seed into a directory there already,
/// by a database with files open, or from a target holding no backup, is
/// refused (SQLCODE -910), and leaves nothing staged.
#[test]
fn a_seed_stops_at_a_gap_and_is_refused_where_it_cannot_be_made() {
    let scratch = Scratch::new("seed-gap");
    let (archive, backups) = (dir_target(&scratch.path("archive")), dir_target(&scratch.path("backups")));
    let (db, stop) = source(&scratch.path("src"), (&archive, &backups));
    archived(&db, (100, 140));
    archived(&db, (200, 240));
    let all = segments(&scratch.path("archive"));
    assert!(all.len() >= 2, "{all:?}");
    std::fs::remove_file(&all[0]).unwrap();
    let journal = Kept::default();
    let report = seed(&scratch.path("member"), (&backups, &archive), &journal).unwrap();
    assert_eq!(report.last, Lsn(stop.0 - 1), "the backup's records alone: {report:?}");
    assert!(report.gap.is_some_and(|at| at > stop), "{report:?}");

    let refused = |dir: &Path, from: &str| seed(dir, (from, &archive), &Kept::default()).err().map(|e| e.code);
    assert_eq!(refused(&scratch.path("member"), &backups), Some(Code::Api), "there already");
    assert_eq!(refused(&scratch.path("other"), &dir_target(&scratch.path("empty"))), Some(Code::Api), "no backup");
    assert!(!scratch.path("other.restoring").exists(), "nothing left staged");
    let options = SeedOptions { dir: scratch.path("third"), location: backups.clone(), archive: None };
    assert_eq!(db.seed_member(&options, &Kept::default()).err().map(|e| e.code), Some(Code::Api), "a database open");
}
