//! The bytes a store keeps of a database's history, its checkpoints kept
//! but the newest and the page versions only they read (RULES.md D2530,
//! D2532), first counted by a walk in the background after opening
//! (D2533).

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::channel;

use turborel::backup::BackupTarget;
use turborel::clock::FixedClock;
use turborel::db::{Database, OpenOptions};
use turborel::disk::store::{hold_walk, space_name};
use turborel::threads::JobPolicy;

use super::{base, fs_of, owned, store_at};
use crate::common::{Scratch, number, rows};

/// A second of the clock, in microseconds.
const SECOND: i64 = 1_000_000;

/// The database in `dir` of `store`, its clock `clock`, no checkpoint
/// taken but those the test asks for.
fn opened_at(store: &Arc<dyn BackupTarget>, dir: &Path, clock: &Arc<FixedClock>) -> Database {
    let db = Database::new();
    db.register_engine(Box::new(crate::database::LockingEngine)).unwrap();
    db.set_clock(Arc::clone(clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.open_files(&fs_of(store), dir, &OpenOptions::default()).unwrap();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    owned(&db);
    db
}

/// RETAINED_HISTORY's row as `user` sees it, each column a count or none
/// for the null value.
fn retained(db: &Database, user: &str) -> Vec<Vec<Option<u64>>> {
    let shown = "SELECT ARCHIVE_BYTES, BACKUP_BYTES, CHECKPOINT_BYTES, PAGE_VERSION_BYTES, TOTAL_BYTES \
                 FROM INFORMATION_SCHEMA.RETAINED_HISTORY";
    rows(&db.session(user), shown).unwrap().iter().map(|r| r.split(',').map(|c| c.parse().ok()).collect()).collect()
}

/// RETAINED_HISTORY's COUNTED as the owner sees it.
fn counted(db: &Database) -> String {
    rows(&db.session("OWNER"), "SELECT TRIM(COUNTED) FROM INFORMATION_SCHEMA.RETAINED_HISTORY").unwrap().concat()
}

/// The count of a database just opened, which its walk has yet to make:
/// the store's parts null and not counted, the total of the rest. Then
/// the walk, held on a thread of its own while the owner reads the same
/// without waiting and `during` runs, and let go. Returns
/// RETAINED_HISTORY's row after.
fn walked_held(db: &Database, during: impl FnOnce()) -> Vec<Vec<Option<u64>>> {
    let uncounted = vec![vec![Some(0), Some(0), None, None, Some(0)]];
    assert_eq!((retained(db, "OWNER"), counted(db)), (uncounted.clone(), "NO".to_owned()), "before the walk");
    let ((signal, heard), (go, wait)) = (channel(), channel::<()>());
    let walker = {
        let db = db.clone();
        std::thread::spawn(move || {
            hold_walk(Box::new(move || {
                signal.send(()).unwrap();
                wait.recv().unwrap();
            }));
            db.run_due().unwrap();
        })
    };
    heard.recv().unwrap();
    assert_eq!((retained(db, "OWNER"), counted(db)), (uncounted, "NO".to_owned()), "a reader during the walk");
    during();
    go.send(()).unwrap();
    walker.join().unwrap();
    assert_eq!(counted(db), "YES");
    retained(db, "OWNER")
}

/// The bytes of the checkpoints of `dir` in `store` but the newest, their
/// objects and manifests, read from the store itself.
fn walked_checkpoints(store: &dyn BackupTarget, dir: &Path) -> u64 {
    let space = space_name(dir);
    let mut kept = store.list(&format!("{space}/-k/")).unwrap();
    kept.pop();
    let bytes = |name: &str| u64::try_from(store.read(name, 0, u32::MAX).unwrap().len()).unwrap();
    kept.iter().map(|k| bytes(k) + bytes(&format!("{space}/-m/{}", k.rsplit('.').next().unwrap()))).sum()
}

/// The bytes of the trees of `dir`'s files in `store`, its chunks, leaves
/// and roots.
fn tree_bytes(store: &dyn BackupTarget, dir: &Path) -> u64 {
    let space = space_name(dir);
    let names = ["-c", "-l", "-t"].iter().flat_map(|kind| store.list(&format!("{space}/{kind}/")).unwrap()).collect::<Vec<_>>();
    names.iter().map(|n| u64::try_from(store.read(n, 0, u32::MAX).unwrap().len()).unwrap()).sum()
}

/// Table B of `n` rows beside T, never changed after.
fn unchanged(db: &Database, n: i64) {
    let s = db.session("APP");
    s.run("CREATE TABLE B (K INTEGER NOT NULL, FILLER CHAR(200))").unwrap();
    for first in (0..n).step_by(500) {
        let values: Vec<String> = (first..n.min(first + 500)).map(|k| format!("({k}, 'b')")).collect();
        s.run(&format!("INSERT INTO B VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
}

/// Changes every row of T, commits and checkpoints, a second later.
fn changed(db: &Database, clock: &FixedClock, at: &mut i64) {
    *at += SECOND;
    clock.set(*at);
    let s = db.session("APP");
    s.run("UPDATE T SET V = V + 1").unwrap();
    s.commit().unwrap();
    db.checkpoint().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2530, D2532. With checkpoints kept a
/// minute, each checkpoint of changed pages keeps the last one's, so the
/// store holds checkpoints and page versions of history, as many bytes of
/// checkpoints as a walk of the store finds and a total of the parts. The
/// pages of a table never changed, which the newest checkpoint reads too,
/// are no part of it. After a crash and an opening the store's parts are
/// null and not counted, to a reader during the walk too, which it never
/// waits for (D2533), and the walk finds the same. Past the minute, a
/// checkpoint lets them go and both count none, and so after a close past
/// it and another opening and walk. A database on a store has no archive
/// or backup here, and counts none of either.
#[test]
fn a_store_counts_the_checkpoints_it_keeps_and_lets_go() {
    let scratch = Scratch::new("retained-store");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let mut at = SECOND;
    let clock = Arc::new(FixedClock::at(at));
    let db = opened_at(&store, &dir, &clock);
    db.set_setting("STORAGE.RETAIN_SECONDS", &number(60)).unwrap();
    base(&db, 300);
    unchanged(&db, 4_000);
    db.checkpoint().unwrap();
    for _ in 0..3 {
        changed(&db, &clock, &mut at);
    }
    let kept = retained(&db, "OWNER");
    let [archive, backup, checkpoints, versions, total] = kept[0][..] else { panic!("{kept:?}") };
    assert_eq!((archive, backup), (Some(0), Some(0)));
    assert_eq!(checkpoints, Some(walked_checkpoints(&*store, &dir)), "as a walk finds");
    assert!(versions.unwrap() > 0, "pages changed since the oldest");
    assert!(versions.unwrap() * 2 < tree_bytes(&*store, &dir), "B's pages, which every checkpoint reads, are none of it");
    assert_eq!(total, Some(checkpoints.unwrap() + versions.unwrap()));
    drop(db);
    let db = opened_at(&store, &dir, &clock);
    assert_eq!(walked_held(&db, || {}), kept, "walked afresh after a crash");
    at += 120 * SECOND;
    changed(&db, &clock, &mut at);
    let none = vec![vec![Some(0), Some(0), Some(0), Some(0), Some(0)]];
    assert_eq!(retained(&db, "OWNER"), none, "past the retention");
    assert_eq!(walked_checkpoints(&*store, &dir), 0);
    // The close's checkpoint keeps the one before while it is young, so
    // the clock passes the retention first.
    clock.set(at + 120 * SECOND);
    db.close().unwrap();
    drop(db);
    let db = opened_at(&store, &dir, &clock);
    assert_eq!(walked_held(&db, || {}), none, "and after an opening");
}

/// Verifies: [EXTENSION] RULES.md D2532. The count follows the checkpoints
/// kept as they are taken, each one adding the last's to the history, and
/// as many bytes of checkpoints as a walk of the store finds at each step,
/// so the sizes it keeps from one count to the next stay exact.
#[test]
fn a_store_counts_each_checkpoint_kept_as_it_is_taken() {
    let scratch = Scratch::new("retained-steps");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let mut at = SECOND;
    let clock = Arc::new(FixedClock::at(at));
    let db = opened_at(&store, &dir, &clock);
    db.set_setting("STORAGE.RETAIN_SECONDS", &number(3_600)).unwrap();
    base(&db, 100);
    db.checkpoint().unwrap();
    let mut last = 0;
    for _ in 0..4 {
        changed(&db, &clock, &mut at);
        let row = &retained(&db, "OWNER")[0];
        let checkpoints = row[2].unwrap();
        assert_eq!(checkpoints, walked_checkpoints(&*store, &dir));
        assert!(checkpoints > last, "one more kept: {checkpoints} after {last}");
        last = checkpoints;
    }
}

/// Verifies: [EXTENSION] RULES.md D2533. A checkpoint taken while the
/// walk after an opening is held counts the history as its sweep walks
/// it, and that count stands. The walk, which found the checkpoints kept
/// before it, is dropped whole as it is let go, so the count is as many
/// bytes of checkpoints as a walk of the store finds after the checkpoint.
#[test]
fn a_checkpoint_during_the_walk_supersedes_it() {
    let scratch = Scratch::new("retained-superseded");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let mut at = SECOND;
    let clock = Arc::new(FixedClock::at(at));
    let db = opened_at(&store, &dir, &clock);
    db.set_setting("STORAGE.RETAIN_SECONDS", &number(3_600)).unwrap();
    base(&db, 100);
    db.checkpoint().unwrap();
    for _ in 0..2 {
        changed(&db, &clock, &mut at);
    }
    let before = retained(&db, "OWNER")[0][2].unwrap();
    drop(db);
    let db = opened_at(&store, &dir, &clock);
    let after = walked_held(&db, || changed(&db, &clock, &mut at));
    assert_eq!(counted(&db), "YES");
    assert_eq!(after[0][2], Some(walked_checkpoints(&*store, &dir)), "as the checkpoint's sweep counted");
    assert!(after[0][2].unwrap() > before, "one more kept than the walk found");
}
