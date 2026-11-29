//! A restore to a point in time while commits are pipelined (RULES.md D25,
//! D163, D164, D441). Sessions commit on threads, each releasing its locks
//! before its commit record is synced, and a restore point is made among
//! them. A restore from a backup through the archive to that point holds
//! exactly the commits whose records the log holds before it, each of
//! which returned committed, and none after.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

use turborel::backup::seed::RecoveryTarget;
use turborel::clock::FixedClock;
use turborel::db::backup::{BackupOptions, RestoreOptions};
use turborel::log::Lsn;
use turborel::value::Value;

use crate::backups::{dir_target, open, options, restored};
use crate::common::{Scratch, rows};

/// Sessions committing at once.
const WRITERS: i64 = 4;

/// Waits until `writers` have returned from `n` commits, as `commits`
/// counts them, failing if one of them stops first.
fn until_committed<T>(commits: &AtomicUsize, n: usize, writers: &[JoinHandle<T>]) {
    while commits.load(Ordering::SeqCst) < n {
        assert!(!writers.iter().any(JoinHandle::is_finished), "a writer stopped");
        thread::yield_now();
    }
}

/// Verifies: [EXTENSION] RULES.md D163, D164; [DESIGN] RULES.md D25, D441.
/// A restore point made while sessions commit, their locks released before
/// their syncs, restores exactly the commits logged before it. Every one
/// of them returned committed. No commit logged after it is there, by its
/// position and by its name.
#[test]
fn a_restore_point_among_pipelined_commits_holds_what_was_logged_before_it() {
    let scratch = Scratch::new("commit-restore");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    let archive = dir_target(&scratch.path("archive"));
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    let (stop, commits) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let writers: Vec<_> = (0..WRITERS)
        .map(|w| {
            let (s, stop, commits) = (db.session("APP"), Arc::clone(&stop), Arc::clone(&commits));
            thread::spawn(move || {
                let mut committed = Vec::new();
                for i in 0.. {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let k = i * WRITERS + w;
                    s.run(&format!("INSERT INTO T VALUES ({k}, {w})")).unwrap();
                    s.commit().unwrap();
                    committed.push((s.canceller().served().take_committed().unwrap(), k));
                    commits.fetch_add(1, Ordering::SeqCst);
                }
                committed
            })
        })
        .collect();
    until_committed(&commits, 1, &writers);
    let Lsn(mark) = db.create_restore_point("AMONG").unwrap();
    // A commit in flight at the point may be logged before it, one each
    // writer at most. One more returned is logged after it.
    let in_flight = usize::try_from(WRITERS).unwrap();
    until_committed(&commits, commits.load(Ordering::SeqCst).saturating_add(in_flight).saturating_add(1), &writers);
    stop.store(true, Ordering::SeqCst);
    let committed: Vec<(u64, i64)> = writers.into_iter().flat_map(|w| w.join().unwrap()).collect();
    db.archive_now().unwrap();
    let before: BTreeSet<i64> = committed.iter().filter(|(at, _)| *at < mark).map(|(_, k)| *k).collect();
    assert!(!before.is_empty() && before.len() < committed.len(), "the point falls among the commits");
    for (n, target) in [RecoveryTarget::Position(Lsn(mark)), RecoveryTarget::Point("AMONG".into())].into_iter().enumerate() {
        let dir = scratch.path(&format!("back{n}"));
        let back = restored(&RestoreOptions { archive: Some(archive.clone()), target, ..options(&dir, &location) }, &clock);
        let held: BTreeSet<i64> = rows(&back.session("APP"), "SELECT K FROM T").unwrap().iter().map(|k| k.parse().unwrap()).collect();
        assert_eq!(held, before, "target {n}");
        back.close().unwrap();
    }
}
