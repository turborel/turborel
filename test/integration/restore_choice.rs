//! The backup a restore to a target takes (RULES.md D1590, D1591). With no
//! backup named, a restore to a position, a time or a restore point takes
//! the newest backup that ended before it. A target before the records of
//! the backup named, or of the earliest when none ended before it, is
//! refused with SQLSTATE TBB02, and nothing is restored. The sequence is
//! GitHub issue 79's.

use std::path::Path;
use std::sync::Arc;

use turborel::backup::seed::RecoveryTarget;
use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::{Chosen, RestoreOptions, RestoreReport};
use turborel::error::{Result, SqlState};
use turborel::log::Lsn;

use crate::backups::options;
use crate::common::Scratch;
use crate::restores::{BETWEEN, Made, SECOND, held, made};

/// Restores into `dir`, from `made`'s backups through its archive, the
/// backup `backup` (empty for the one chosen) to `target`.
pub(crate) fn restore(made: &Made, dir: &Path, (backup, target): (&str, RecoveryTarget), clock: &Arc<FixedClock>) -> Result<RestoreReport> {
    let opts = RestoreOptions { archive: Some(made.archive.clone()), backup: backup.to_owned(), target, ..options(dir, &made.location) };
    let restorer = Database::new();
    restorer.set_clock(Arc::clone(clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    restorer.restore(&opts)
}

/// Verifies: [EXTENSION] RULES.md D1590, D164. Of issue 79's sequence, a
/// restore with no backup named to restore point P's position, to the
/// time between P and row 2, or to P takes backup one, the newest that
/// ended before each, and holds row 1 alone. To a time after row 2 and
/// before backup two ended it takes one too and holds rows 1 and 2. To a
/// time after backup two, or to the end, it takes two and holds all three.
///
/// Regression test (R-TEST-7). The newest backup was taken whatever the
/// target, so the position and the time were restored past, holding row
/// 2, and P was refused.
#[test]
fn a_target_before_the_newest_backup_takes_the_backup_before_it() {
    let scratch = Scratch::new("restore-choice");
    let clock = Arc::new(FixedClock::at(SECOND));
    let made = made(&scratch.path("issue"), &clock);
    let [one, two] = made.ids.clone();
    let cases = [
        (RecoveryTarget::Position(made.point), &one, Chosen::Before, vec!["1"]),
        (RecoveryTarget::Time(BETWEEN), &one, Chosen::Before, vec!["1"]),
        (RecoveryTarget::Point("P".into()), &one, Chosen::Before, vec!["1"]),
        (RecoveryTarget::Time(6 * SECOND + 500_000), &one, Chosen::Before, vec!["1", "2"]),
        (RecoveryTarget::Time(9 * SECOND), &two, Chosen::Before, vec!["1", "2", "3"]),
        (RecoveryTarget::End, &two, Chosen::Newest, vec!["1", "2", "3"]),
    ];
    for (n, (target, backup, chosen, ids)) in cases.into_iter().enumerate() {
        let dir = scratch.path(&format!("back{n}"));
        let report = restore(&made, &dir, ("", target), &clock).unwrap();
        assert_eq!((&report.backup, report.chosen), (backup, chosen), "case {n}");
        assert_eq!(held(&dir, &clock), ids, "case {n}");
    }
}

/// Verifies: [EXTENSION] RULES.md D1591, D164. Of issue 79's sequence,
/// backup one named restores to P's position, to the time between P and
/// row 2, and to P, holding row 1. Backup two named refuses each, as it
/// holds row 2, with SQLSTATE TBB02 and nothing restored. With no backup
/// named, a position before backup one's records, a time before it
/// began, and a restore point never made are refused too.
///
/// Regression test (R-TEST-7). Recovery took a target as met when the
/// first record read was past it, so backup two was restored as it was,
/// "0 records replayed".
#[test]
fn a_target_before_the_backup_s_records_is_refused() {
    let scratch = Scratch::new("restore-refused");
    let clock = Arc::new(FixedClock::at(SECOND));
    let made = made(&scratch.path("issue"), &clock);
    let [one, two] = made.ids.clone();
    let targets = [RecoveryTarget::Position(made.point), RecoveryTarget::Time(BETWEEN), RecoveryTarget::Point("P".into())];
    for (n, target) in targets.into_iter().enumerate() {
        let dir = scratch.path(&format!("one{n}"));
        let report = restore(&made, &dir, (&one, target.clone()), &clock).unwrap();
        assert_eq!(report.chosen, Chosen::Named, "case {n}");
        assert_eq!(held(&dir, &clock), ["1"], "case {n}");
        let refused = scratch.path(&format!("two{n}"));
        let e = restore(&made, &refused, (&two, target), &clock).unwrap_err();
        assert_eq!(e.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "case {n}: {e}");
        assert!(!refused.exists() && !scratch.path(&format!("two{n}.restoring")).exists(), "case {n}");
    }
    let histories = || std::fs::read_dir(scratch.path("issue").join("archive").join("archive")).unwrap().count();
    let before = histories();
    let unreached = [RecoveryTarget::Position(Lsn(1)), RecoveryTarget::Time(SECOND), RecoveryTarget::Point("NONE".into())];
    for (n, target) in unreached.into_iter().enumerate() {
        let e = restore(&made, &scratch.path(&format!("none{n}")), ("", target), &clock).unwrap_err();
        assert_eq!(e.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "case {n}: {e}");
    }
    assert_eq!(histories(), before, "a restore refused claims no timeline");
}

/// Verifies: [EXTENSION] RULES.md D1596, D1590, D164. A backup taken after
/// the clock stepped back from a commit is dated at that commit's time,
/// not the clock's. So a restore to a time between the clock's and the
/// commit's is refused with SQLSTATE TBB02, as the backup holds the
/// commit, and is not restored holding it.
///
/// Regression test (R-TEST-7). The backup was dated by the clock alone,
/// so it seemed to end before the time and was restored holding the
/// later commit.
#[test]
fn a_backup_is_dated_at_or_after_the_commits_it_holds() {
    let scratch = Scratch::new("restore-dated");
    let clock = Arc::new(FixedClock::at(SECOND));
    let root = scratch.path("db");
    let db = crate::backups::open(&root, &clock);
    let archive = crate::backups::dir_target(&scratch.path("archive"));
    db.set_setting("ARCHIVE.TARGET", &turborel::value::Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &turborel::value::Value::Char("ON".into())).unwrap();
    clock.set(5 * SECOND);
    crate::backups::base(&db, 1);
    clock.set(2 * SECOND);
    let location = crate::backups::dir_target(&scratch.path("backups"));
    db.backup(&turborel::db::backup::BackupOptions { location: location.clone(), ..Default::default() }).unwrap();
    db.archive_now().unwrap();
    let made = Made { location, archive, ids: [String::new(), String::new()], point: Lsn(0) };
    let e = restore(&made, &scratch.path("back"), ("", RecoveryTarget::Time(3 * SECOND)), &clock).unwrap_err();
    assert_eq!(e.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "{e}");
}
