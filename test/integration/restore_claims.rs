//! What restores and backups at once claim (RULES.md D1592, D1594,
//! D1595). A restore claims its timeline by writing the timeline's history
//! to the archive, before its work, and one that finds the number taken
//! takes the next. A backup claims its id by writing its image first. A
//! restore point's name is claimed while the point is made.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use turborel::backup::seed::RecoveryTarget;
use turborel::backup::timeline::history_name;
use turborel::backup::{BACKUPS, BackupTarget, DirectoryProvider, HISTORY_SUFFIX, TargetProvider};
use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::{BackupOptions, RestoreOptions};
use turborel::error::Result;

use crate::backups::{base, dir_target, open, options};
use crate::common::Scratch;
use crate::restore_choice::restore;
use crate::restores::{SECOND, held, made};

/// A target over a directory's that, the first time an object of `kind`
/// is begun, writes one of its name first, as a restore or a backup at
/// once would, and notes whether `staged` was there then.
struct Rival {
    inner: Arc<dyn BackupTarget>,
    kind: fn(&str) -> bool,
    staged: PathBuf,
    raced: AtomicBool,
    staged_then: AtomicBool,
}

impl BackupTarget for Rival {
    fn location(&self) -> String {
        self.inner.location()
    }
    fn begin(&self, name: &str) -> Result<u64> {
        if (self.kind)(name) && !self.raced.swap(true, Ordering::SeqCst) {
            let upload = self.inner.begin(name)?;
            self.inner.finish(upload)?;
            self.staged_then.store(self.staged.exists(), Ordering::SeqCst);
        }
        self.inner.begin(name)
    }
    fn write(&self, upload: u64, bytes: &[u8]) -> Result<()> {
        self.inner.write(upload, bytes)
    }
    fn finish(&self, upload: u64) -> Result<()> {
        self.inner.finish(upload)
    }
    fn abandon(&self, upload: u64) -> Result<()> {
        self.inner.abandon(upload)
    }
    fn read(&self, name: &str, offset: u64, max: u32) -> Result<Vec<u8>> {
        self.inner.read(name, offset, max)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        self.inner.list(prefix)
    }
    fn remove(&self, name: &str) -> Result<()> {
        self.inner.remove(name)
    }
}

/// Opens the one `Rival` at every location of the scheme `rival`.
struct Rivals(Arc<Rival>);

impl TargetProvider for Rivals {
    fn scheme(&self) -> &'static str {
        "rival"
    }
    fn open(&self, _location: &str) -> Result<Arc<dyn BackupTarget>> {
        Ok(Arc::clone(&self.0) as Arc<dyn BackupTarget>)
    }
}

/// A rival over the directory target at `location`, racing objects of
/// `kind`, noting `staged`.
fn rival(location: &str, kind: fn(&str) -> bool, staged: PathBuf) -> Arc<Rival> {
    let inner = DirectoryProvider.open(location).unwrap();
    Arc::new(Rival { inner, kind, staged, raced: AtomicBool::new(false), staged_then: AtomicBool::new(false) })
}

/// Verifies: [EXTENSION] RULES.md D1592, D165. Four restores at once
/// through one archive each succeed, on timelines 2 to 5, each of its own.
/// Each history chains to timeline 1 at the restore's branch, so a
/// restore along each timeline holds the rows of the first database and
/// branches where it did.
///
/// Regression test (R-TEST-7). Each read the archive's highest timeline
/// and took the next, so all chose one, and all but the first failed
/// with SQLSTATE TB910 once their recovery was done.
#[test]
fn restores_at_once_through_one_archive_each_take_a_timeline() {
    let scratch = Scratch::new("restore-at-once");
    let clock = Arc::new(FixedClock::at(SECOND));
    let made = made(&scratch.path("issue"), &clock);
    let threads: Vec<_> = (0..4)
        .map(|n| {
            let (made, clock, dir) = (made.clone(), Arc::clone(&clock), scratch.path(&format!("c{n}")));
            std::thread::spawn(move || restore(&made, &dir, ("", RecoveryTarget::End), &clock))
        })
        .collect();
    let mut reports: Vec<_> = threads.into_iter().map(|t| t.join().unwrap().unwrap()).collect();
    reports.sort_by_key(|r| r.timeline);
    assert_eq!(reports.iter().map(|r| r.timeline).collect::<Vec<_>>(), [2, 3, 4, 5]);
    for (n, report) in reports.iter().enumerate() {
        let history = scratch.path("issue").join("archive").join(history_name(report.timeline));
        assert!(history.exists(), "{}", history.display());
        let opts = RestoreOptions {
            archive: Some(made.archive.clone()),
            timeline: Some(report.timeline),
            ..options(&scratch.path(&format!("along{n}")), &made.location)
        };
        let restorer = Database::new();
        restorer.set_clock(Arc::clone(&clock) as Arc<dyn turborel::clock::Clock>).unwrap();
        let along = restorer.restore(&opts).unwrap();
        assert_eq!(along.last, report.last, "the history names the branch");
        assert_eq!(held(&scratch.path(&format!("along{n}")), &clock), ["1", "2", "3"]);
    }
}

/// Verifies: [EXTENSION] RULES.md D1592. A restore whose timeline another
/// claims between its reading of the archive and its writing of the
/// history takes the next number, 3, and the claim comes before its work,
/// no staging directory made yet.
///
/// Regression test (R-TEST-7). The history's writing failed with SQLSTATE
/// TB910 after the whole recovery.
#[test]
fn a_restore_whose_timeline_is_taken_takes_the_next() {
    let scratch = Scratch::new("restore-rival");
    let clock = Arc::new(FixedClock::at(SECOND));
    let made = made(&scratch.path("issue"), &clock);
    let dir = scratch.path("back");
    let archive = rival(&made.archive, |name| name.ends_with(HISTORY_SUFFIX), scratch.path("back.restoring"));
    let opts = RestoreOptions { archive: Some("rival:archive".into()), ..options(&dir, &made.location) };
    let restorer = Database::new();
    restorer.set_clock(Arc::clone(&clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    restorer.register_target_provider(Arc::new(Rivals(Arc::clone(&archive)))).unwrap();
    let report = restorer.restore(&opts).unwrap();
    assert_eq!(report.timeline, 3);
    assert!(archive.raced.load(Ordering::SeqCst), "the rival took 2");
    assert!(!archive.staged_then.load(Ordering::SeqCst), "claimed before the files were made");
    assert_eq!(held(&dir, &clock), ["1", "2", "3"]);
}

/// Verifies: [EXTENSION] RULES.md D1594. A backup whose id another backup
/// takes between its look at the target and its first object, as two
/// databases may in one microsecond, takes the next id and finishes.
///
/// Regression test (R-TEST-7). The id was taken by a look alone, and the
/// backup failed with SQLSTATE TB910 at its first object.
#[test]
fn a_backup_whose_id_is_taken_takes_the_next() {
    let scratch = Scratch::new("backup-rival");
    let clock = Arc::new(FixedClock::at(SECOND));
    let db = open(&scratch.path("db"), &clock);
    base(&db, 3);
    let target = rival(&dir_target(&scratch.path("target")), |name| name.starts_with(BACKUPS), scratch.path("none"));
    db.register_target_provider(Arc::new(Rivals(Arc::clone(&target)))).unwrap();
    let report = db.backup(&BackupOptions { location: "rival:target".into(), ..BackupOptions::default() }).unwrap();
    assert!(target.raced.load(Ordering::SeqCst));
    assert!(report.id.ends_with("-000001"), "{}", report.id);
    assert_eq!(db.verify_backup("rival:target", &report.id).unwrap().backups, 1);
}

/// Verifies: [EXTENSION] RULES.md D1595, D164. Of eight restore points of
/// one name made at once, one is made and the others are refused.
///
/// Regression test (R-TEST-7). Each read the history before any noted its
/// point, so several were made of one name.
#[test]
fn restore_points_of_one_name_at_once_make_one() {
    let scratch = Scratch::new("points-at-once");
    let clock = Arc::new(FixedClock::at(SECOND));
    let db = Arc::new(open(&scratch.path("db"), &clock));
    base(&db, 1);
    let made = Arc::new(Mutex::new(0));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (db, made) = (Arc::clone(&db), Arc::clone(&made));
            std::thread::spawn(move || {
                if db.create_restore_point("SAME").is_ok() {
                    *made.lock().unwrap() += 1;
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(*made.lock().unwrap(), 1);
}
