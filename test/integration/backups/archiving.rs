//! What a database claims as it first archives (RULES.md D1597). A
//! database restored with no archive named takes the timeline after the
//! backup's, and claims it in an archive by writing the timeline's history
//! there as it first archives. One that finds the timeline claimed by
//! another database archives nothing there.

use std::path::Path;
use std::sync::Arc;

use turborel::backup::timeline::{ARCHIVE_TIMELINE_TAKEN, history_name};
use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::{BackupOptions, RestoreOptions};
use turborel::threads::JobPolicy;
use turborel::value::Value;

use super::restores::SECOND;
use super::{base, contents, dir_target, open, options, restored};
use crate::common::Scratch;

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
    let db = open(&scratch.path("db"), &clock);
    let (location, archive) = (dir_target(&scratch.path("backups")), dir_target(&scratch.path("archive")));
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    base(&db, 3);
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    db.archive_now().unwrap();
    db.close().unwrap();
    clock.set(2 * SECOND);
    let first = restored(&options(&scratch.path("first"), &location), &clock);
    assert_eq!(first.setting("ARCHIVE.TIMELINE").unwrap().to_string(), "2");
    changed(&first, 10);
    first.archive_now().unwrap();
    first.close().unwrap();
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
