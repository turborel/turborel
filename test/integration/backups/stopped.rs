//! The archive at a clean stop (RULES.md D4150, D4151). A database closed
//! cleanly with ARCHIVE.MODE ON archives every durable record not yet
//! archived, as a segment short of ARCHIVE.SEGMENT_BYTES if need be, and
//! tells the last archived. The segment written later, as it runs again,
//! begins past it, so a restore through the archive reads each record
//! once. A target out of reach holds the close no longer than its bound,
//! and the close tells how far the archive goes.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::{BackupOptions, RestoreOptions};
use turborel::diagnostics::Event;
use turborel::error::Code;
use turborel::threads::JobPolicy;
use turborel::value::Value;

use super::restores::SECOND;
use super::{base, contents, dir_target, open, options, restored};
use crate::common::{Kept, Scratch, number};

/// `db` archiving into `archive`, its records waiting `timeout_ms` before
/// a segment short of its bytes is written, its jobs run only when asked,
/// and its events kept.
fn archiving(db: &Database, archive: &str, timeout_ms: i64) -> Kept {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.into())).unwrap();
    db.set_setting("ARCHIVE.TIMEOUT_MS", &number(timeout_ms)).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    kept
}

/// Inserts row `k` into APP.T and commits.
fn commit_row(db: &Database, k: i64) {
    let s = db.session("APP");
    s.run(&format!("INSERT INTO T VALUES ({k}, 'r{k}')")).unwrap();
    s.run("COMMIT").unwrap();
}

/// The keys of APP.T in the database restored into `dir` from the newest
/// backup at `location`, through the archive there along timeline 1, the
/// one an earlier restore's timeline branched from.
fn restored_keys(dir: &Path, location: &str, clock: &Arc<FixedClock>) -> Vec<String> {
    let through = RestoreOptions { archive: Some(location.to_owned()), timeline: Some(1), ..options(dir, location) };
    let db = restored(&through, clock);
    let keys = contents(&db).iter().map(|r| r.split(',').next().unwrap().to_owned()).collect();
    db.close().unwrap();
    keys
}

/// The positions each `ArchivedAtStop` told, and each `ArchiveBehind`'s
/// with its code.
type Told = (Vec<Option<u64>>, Vec<(Option<u64>, Code)>);

/// What `kept` told of the archive at a stop, as `Told` says.
fn told(kept: &Kept) -> Told {
    let (mut archived, mut behind) = (Vec::new(), Vec::new());
    for event in kept.events() {
        match event {
            Event::ArchivedAtStop { through } => archived.push(through),
            Event::ArchiveBehind { through, error } => behind.push((through, error.code)),
            _ => {}
        }
    }
    (archived, behind)
}

/// Verifies: [EXTENSION] RULES.md D4150, D163, D164. A database archiving
/// with ARCHIVE.TIMEOUT_MS of ten minutes is backed up, row 10 committed
/// after, and closed. The close archives row 10's records, short of a
/// segment's bytes, and tells the last record archived. A restore of the
/// backup through the archive holds row 10. Opened again, row 11 committed
/// and archived, and closed, a second restore along the database's
/// timeline holds each row once, the segment of the close and the one
/// after read in turn.
///
/// Regression test (R-TEST-7). The close archived nothing, so the restore
/// lacked row 10, though it was durable in the database's directory.
#[test]
fn a_clean_close_archives_every_durable_record() {
    let scratch = Scratch::new("archive-at-close");
    let clock = Arc::new(FixedClock::at(SECOND));
    let location = dir_target(&scratch.path("t"));
    let db = open(&scratch.path("db"), &clock);
    let kept = archiving(&db, &location, 600_000);
    base(&db, 3);
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    commit_row(&db, 10);
    db.close().unwrap();
    let (archived, behind) = told(&kept);
    assert!(archived.len() == 1 && archived[0].is_some() && behind.is_empty(), "{archived:?} {behind:?}");
    assert_eq!(restored_keys(&scratch.path("r1"), &location, &clock), ["0", "1", "2", "10"]);
    let db = open(&scratch.path("db"), &clock);
    let kept = archiving(&db, &location, 600_000);
    commit_row(&db, 11);
    let next = db.archive_now().unwrap();
    assert!(next > archived[0].map(turborel::log::Lsn), "the next segment begins past the close's");
    db.close().unwrap();
    let (again, behind) = told(&kept);
    assert!(again.len() == 1 && again[0] >= next.map(|at| at.0) && behind.is_empty(), "{again:?} {behind:?}");
    assert_eq!(restored_keys(&scratch.path("r2"), &location, &clock), ["0", "1", "2", "10", "11"]);
}

/// Verifies: [EXTENSION] RULES.md D4151, D163. A database archives row 0
/// to 2, commits row 10, and its target is then out of reach, a file where
/// its directory was. Its close tries the archive until ARCHIVE.TIMEOUT_MS,
/// 400 ms, passes, closes, and tells the archive behind at the last record
/// archived, SQLCODE -915. The target back, the database opened again
/// archives row 10, as its log kept it, and a restore through the archive
/// holds it.
#[test]
fn a_close_with_its_target_out_of_reach_is_bounded_and_told() {
    let scratch = Scratch::new("archive-at-close-unreachable");
    let clock = Arc::new(FixedClock::at(SECOND));
    let (held, away) = (scratch.path("t"), scratch.path("t-away"));
    let location = dir_target(&held);
    let db = open(&scratch.path("db"), &clock);
    let kept = archiving(&db, &location, 400);
    base(&db, 3);
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    let last = db.archive_now().unwrap().map(|at| at.0);
    commit_row(&db, 10);
    std::fs::rename(&held, &away).unwrap();
    std::fs::write(&held, b"no directory").unwrap();
    let began = Instant::now();
    db.close().unwrap();
    let took = began.elapsed();
    assert!(took >= Duration::from_millis(400) && took < Duration::from_secs(30), "{took:?}");
    assert_eq!(told(&kept), (vec![], vec![(last, Code::Io)]));
    std::fs::remove_file(&held).unwrap();
    std::fs::rename(&away, &held).unwrap();
    let db = open(&scratch.path("db"), &clock);
    archiving(&db, &location, 400);
    db.close().unwrap();
    assert_eq!(restored_keys(&scratch.path("r"), &location, &clock), ["0", "1", "2", "10"]);
}
