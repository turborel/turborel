//! What a database claims as it first archives (RULES.md D1597). A
//! database restored with no archive named takes the timeline after the
//! backup's, and claims it in an archive by writing the timeline's history
//! there as it first archives. One that finds the timeline claimed by
//! another database archives nothing there. It is told so once, and
//! ARCHIVE_STATUS shows it (D1615). Only a restore or a copy begins a
//! timeline, so SET DATABASE refuses ARCHIVE.TIMELINE.

use std::path::Path;
use std::sync::Arc;

use turborel::backup::timeline::{ARCHIVE_TIMELINE_TAKEN, history_name};
use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::{BackupOptions, RestoreOptions};
use turborel::error::Code;
use turborel::threads::JobPolicy;
use turborel::value::Value;

use super::restores::SECOND;
use super::{base, contents, dir_target, open, options, restored};
use crate::common::{Kept, Scratch, exec, number, rows};

/// The objects of timeline `timeline` the archive in `dir` holds.
fn archived(dir: &Path, timeline: u32) -> usize {
    std::fs::read_dir(dir.join("archive").join(format!("{timeline:08}"))).map_or(0, Iterator::count)
}

/// `db` with its jobs run only when asked, and row `k` committed.
fn changed(db: &Database, k: i64) {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    let s = db.session("APP");
    s.run(&format!("INSERT INTO T VALUES ({k}, 'r{k}')")).unwrap();
    s.run("COMMIT").unwrap();
}

/// A database archiving into `archive` and backed up to `backups` under
/// `scratch`, with the backup restored into `first` at 2 seconds with no
/// archive named, which takes timeline 2 and claims it as it archives row
/// 10. Returns the backups' and the archive's locations.
fn first_claimed(scratch: &Scratch, clock: &Arc<FixedClock>) -> (String, String) {
    let db = open(&scratch.path("db"), clock);
    let (location, archive) = (dir_target(&scratch.path("backups")), dir_target(&scratch.path("archive")));
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    base(&db, 3);
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    db.archive_now().unwrap();
    db.close().unwrap();
    clock.set(2 * SECOND);
    let first = restored(&options(&scratch.path("first"), &location), clock);
    assert_eq!(first.setting("ARCHIVE.TIMELINE").unwrap().to_string(), "2");
    changed(&first, 10);
    first.archive_now().unwrap();
    first.close().unwrap();
    (location, archive)
}

/// Verifies: [EXTENSION] RULES.md D1597, D1592. Two databases are restored
/// from one backup to its end with no archive named, so each takes
/// timeline 2 after the same last record, a second apart. The first to
/// archive claims timeline 2 in the archive, its history written. The
/// second is refused with SQLSTATE TBB03, naming the timeline, and
/// archives nothing. The backup restored again through the archive takes
/// timeline 3 and archives there, and a restore along timeline 2 holds the
/// first's row and not the second's.
///
/// Regression test (R-TEST-7). Both archived under timeline 2 with no
/// error, and a restore along it read the two databases' records as one.
#[test]
fn databases_restored_with_no_archive_never_archive_under_one_timeline() {
    let scratch = Scratch::new("archive-claimed");
    let clock = Arc::new(FixedClock::at(SECOND));
    let (location, archive) = first_claimed(&scratch, &clock);
    let held = scratch.path("archive");
    assert!(held.join(history_name(2)).exists(), "the first claimed timeline 2");
    let first_segments = archived(&held, 2);
    clock.set(3 * SECOND);
    let second = restored(&options(&scratch.path("second"), &location), &clock);
    assert_eq!(second.setting("ARCHIVE.TIMELINE").unwrap().to_string(), "2");
    changed(&second, 20);
    let refused = second.archive_now().unwrap_err();
    assert_eq!(refused.sqlstate(), ARCHIVE_TIMELINE_TAKEN, "{refused}");
    assert!(refused.to_string().contains("timeline 2"), "{refused}");
    assert_eq!(archived(&held, 2), first_segments, "the second archived nothing");
    second.close().unwrap();
    let through = |name: &str, timeline: Option<u32>| {
        let opts = RestoreOptions { archive: Some(archive.clone()), timeline, ..options(&scratch.path(name), &location) };
        restored(&opts, &clock)
    };
    let again = through("again", None);
    assert_eq!(again.setting("ARCHIVE.TIMELINE").unwrap().to_string(), "3");
    changed(&again, 30);
    assert!(again.archive_now().unwrap().is_some(), "it archives under the timeline it claimed");
    again.close().unwrap();
    let along = through("along", Some(2));
    let rows = contents(&along);
    assert!(rows.iter().any(|r| r.contains("r10")) && !rows.iter().any(|r| r.contains("r20")), "{rows:?}");
    along.close().unwrap();
}

/// ARCHIVE_STATUS of `db`, as its owner OWNER sees it.
fn status(db: &Database) -> Vec<String> {
    let shown = "SELECT TARGET, TIMELINE, TRIM(STATE), LAST_ARCHIVED FROM INFORMATION_SCHEMA.ARCHIVE_STATUS";
    rows(&db.session("OWNER"), shown).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D1615, D1597. A database restored with
/// no archive named finds its timeline 2 claimed by another. Its archive
/// job keeps refusing it a round each, with no failure of the job's, and
/// the refusal is told once as an event, SQLSTATE TBB03, though
/// `archive_now` is refused too. ARCHIVE_STATUS shows ARCHIVING before
/// any round, then TIMELINE TAKEN and timeline 2, and no record archived.
/// Its ARCHIVE.TARGET set to an archive of its own, it archives there,
/// and ARCHIVE_STATUS shows ARCHIVING and the last record archived.
/// The view shows another user no row.
///
/// Regression test (R-TEST-7). Each round told the refusal again as the
/// job's failure, and no view showed the timeline taken.
#[test]
fn a_timeline_taken_is_told_once_and_shown() {
    let scratch = Scratch::new("archive-taken-told");
    let clock = Arc::new(FixedClock::at(SECOND));
    let (location, archive) = first_claimed(&scratch, &clock);
    clock.set(3 * SECOND);
    let second = restored(&options(&scratch.path("second"), &location), &clock);
    second.create_user("OWNER", b"x").unwrap();
    second.set_owner("OWNER").unwrap();
    let kept = Kept::default();
    second.set_diagnostics(Box::new(kept.clone())).unwrap();
    changed(&second, 20);
    assert_eq!(status(&second), [format!("{archive},2,ARCHIVING,NULL")]);
    let on = Value::Char("ON".into());
    for _ in 0..3 {
        second.set_setting("ARCHIVE.MODE", &on).unwrap();
        second.run_due().unwrap();
    }
    assert_eq!(second.archive_now().unwrap_err().sqlstate(), ARCHIVE_TIMELINE_TAKEN);
    let told = kept.taken().into_iter().filter(|(_, e)| e.contains("holds timeline 2 of another database")).count();
    assert_eq!(told, 1, "told once");
    assert_eq!(status(&second), [format!("{archive},2,TIMELINE TAKEN,NULL")]);
    assert_eq!(rows(&second.session("APP"), "SELECT * FROM INFORMATION_SCHEMA.ARCHIVE_STATUS").unwrap(), Vec::<String>::new());
    let own = dir_target(&scratch.path("own"));
    second.set_setting("ARCHIVE.TARGET", &Value::Char(own.clone().into())).unwrap();
    second.run_due().unwrap();
    assert!(second.archive_now().unwrap().is_some(), "it archives into its own");
    let shown = status(&second);
    assert!(shown.len() == 1 && shown[0].starts_with(&format!("{own},2,ARCHIVING,")) && !shown[0].ends_with("NULL"), "{shown:?}");
    second.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D1597. SET DATABASE refuses
/// ARCHIVE.TIMELINE set or reset (SQLCODE -103), and `set_setting`,
/// `reset_setting` and `set_setting_default` refuse it (SQLCODE -910),
/// each naming restore. It stays 1, and other settings are set as
/// before.
///
/// Regression test (R-TEST-7). A timeline set by hand was archived under
/// with no lineage recorded, so it claimed nothing.
#[test]
fn archive_timeline_is_refused_by_hand() {
    let scratch = Scratch::new("archive-timeline-by-hand");
    let clock = Arc::new(FixedClock::at(SECOND));
    let db = open(&scratch.path("db"), &clock);
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    let owner = db.session("OWNER");
    for sql in ["SET DATABASE ARCHIVE.TIMELINE = 2", "SET DATABASE ARCHIVE.TIMELINE TO DEFAULT"] {
        assert_eq!(exec(&owner, sql).unwrap_err(), Code::SyntaxRule, "{sql}");
    }
    let refused = db.set_setting("archive.timeline", &number(2)).unwrap_err();
    assert!(refused.code == Code::Api && refused.msg.contains("restore"), "{refused}");
    assert_eq!(db.reset_setting("ARCHIVE.TIMELINE").unwrap_err().code, Code::Api);
    assert_eq!(db.set_setting_default("ARCHIVE.TIMELINE", &number(2)).unwrap_err().code, Code::Api);
    assert_eq!(db.setting("ARCHIVE.TIMELINE").unwrap().to_string(), "1");
    exec(&owner, "SET DATABASE ARCHIVE.TIMEOUT_MS = 5").unwrap();
    db.close().unwrap();
}
