//! A database kept by no group whose disk fills, so a write or sync of its
//! log fails and stops its changes, opened again in place once the disk
//! has room (RULES.md D25, D3820). It is so for a database created in its
//! directory and for one opened again from files it held, each time the
//! disk fills. A database whose log failed closes as a crash leaves it,
//! giving its directory's lock up (RULES.md D3823), and a checkpoint that
//! fails on a full disk is taken once the disk has room.

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions, Opened};
use turborel::disk::io::FileSystem;
use turborel::error::{Code, SqlState};
use turborel::value::Value;

use crate::common::{exec, rows};
use full::FullDisk;

/// A disk that fills and is freed, written once in `support/` for the tests of a replica's disk too (RULES.md R-TEST-10).
#[path = "../../support/src/full.rs"]
pub(crate) mod full;

/// The longest the automatic test waits for the job to open the database
/// again. Its tries come a second apart at first.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long the automatic test sleeps between looks.
const NAP: Duration = Duration::from_millis(50);

/// Where each test keeps its database on its disk.
const DIR: &str = "/db";

/// A disk that fills, and the file system over it.
fn disk() -> (Arc<FullDisk>, Arc<dyn FileSystem>) {
    let disk = Arc::new(FullDisk::new());
    let fs: Arc<dyn FileSystem> = disk.clone();
    (disk, fs)
}

/// The database kept in `DIR` of `fs`, opened as `policy` runs its jobs,
/// and how it opened. T is made in one created.
fn opened(fs: &Arc<dyn FileSystem>, policy: &str) -> (Database, Opened) {
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char(policy.into())).unwrap();
    let opened = db.open_files(fs, Path::new(DIR), &OpenOptions::default()).unwrap();
    if opened == Opened::Created {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").unwrap();
    }
    (db, opened)
}

/// Inserts `k` into T in a session of its own and commits it.
fn insert(db: &Database, k: u32) -> Result<(), Code> {
    let s = db.session("APP");
    exec(&s, &format!("INSERT INTO T VALUES ({k})"))?;
    s.commit().map_err(|e| e.code)
}

/// T's keys.
fn keys(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap()
}

/// The key whose commit fails on a full disk in the round of `k`.
fn lost(k: u32) -> u32 {
    k + 1000
}

/// A key a change refused while the disk is full in the round of `k`
/// would insert, held by no transaction in doubt.
fn refused(k: u32) -> u32 {
    k + 2000
}

/// Fills `disk` under `db`, whose commit of `lost(k)` then fails, so its
/// changes stop (SQLCODE -915) while its reads go on. A session of it is
/// given.
fn filled(disk: &FullDisk, db: &Database, k: u32) -> turborel::db::Session {
    let before = keys(db);
    disk.fill(true);
    assert!(insert(db, lost(k)).is_err(), "the commit fails on a full disk");
    assert_eq!(insert(db, refused(k)).err(), Some(Code::Io), "its changes stopped");
    assert!(db.log_failure().is_some());
    let s = db.session("APP");
    assert_eq!(rows(&s, "SELECT K FROM T ORDER BY K").unwrap(), before, "its reads go on");
    s
}

/// One fill and freeing of `disk` under `db`, as the module tells: while
/// full it is not opened again and refuses changes as before; freed, it
/// is opened again in place, the session `s` of before refused, and it
/// takes `k` with no restart. Its keys before are kept, the commit that
/// failed not among them, as its record never reached the disk.
fn round(disk: &FullDisk, db: &Database, k: u32) {
    let before = keys(db);
    let s = filled(disk, db, k);
    let no_room = db.reopen_if_stopped().unwrap_err();
    assert_eq!(no_room.code, Code::Io, "no room yet: {no_room}");
    assert_eq!(keys(db), before, "not tried, so its reads go on");
    assert_eq!(insert(db, refused(k)).err(), Some(Code::Io), "still refusing changes");
    disk.fill(false);
    assert!(db.reopen_if_stopped().unwrap(), "opened again once the disk has room");
    assert_eq!(exec(&s, "VALUES 1").err(), Some(Code::Connection), "a session of before is refused");
    assert_eq!(keys(db), before, "what it held, and not the commit that failed");
    insert(db, k).unwrap();
    assert!(!db.reopen_if_stopped().unwrap(), "taking changes, it is left as it is");
}

/// Verifies: [DESIGN] RULES.md D25, D3820. A database created in its
/// directory, whose disk fills twice and is freed each time, is opened
/// again in place each time once the disk has room, and takes a commit
/// with no restart. Closed and opened again from its files, so too twice
/// more. While full it serves reads and refuses changes (SQLCODE -915), and
/// is not opened again. Its directory's lock is given up as it closes.
/// Regression test (R-TEST-7). Before, it took no change after its disk
/// was freed until the process opened it again.
#[test]
fn a_database_whose_disk_filled_opens_again_once_it_has_room() {
    let (disk, fs) = disk();
    let (db, how) = opened(&fs, "MANUAL");
    assert_eq!(how, Opened::Created);
    insert(&db, 1).unwrap();
    round(&disk, &db, 2);
    round(&disk, &db, 3);
    db.close().unwrap();
    drop(db);
    let (again, how) = opened(&fs, "MANUAL");
    assert_eq!(how, Opened::Reopened);
    round(&disk, &again, 4);
    round(&disk, &again, 5);
    assert_eq!(keys(&again), ["1", "2", "3", "4", "5"]);
    again.close().unwrap();
    let (last, _) = opened(&fs, "MANUAL");
    assert_eq!(keys(&last), ["1", "2", "3", "4", "5"]);
}

/// Inserts `k` until it is committed, or `PATIENCE` passes.
fn committed_within(db: &Database, k: u32) -> bool {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if insert(db, k).is_ok() {
            return true;
        }
        thread::sleep(NAP);
    }
    false
}

/// Verifies: [DESIGN] RULES.md D3820. A database a program asked to be
/// opened again once its log fails (`reopen_when_stopped`), its jobs on
/// their own threads, is opened again by its job `turborel-reopen` each
/// time its disk fills and is freed, twice, and takes a commit with no
/// restart. Regression test (R-TEST-7).
#[test]
fn its_job_opens_a_database_again_each_time_its_disk_is_freed() {
    let (disk, fs) = disk();
    let (db, _) = opened(&fs, "AUTOMATIC");
    db.reopen_when_stopped().unwrap();
    db.reopen_when_stopped().unwrap();
    assert_eq!(db.jobs().iter().filter(|job| job.label == "turborel-reopen").count(), 1, "one job, asked twice");
    insert(&db, 1).unwrap();
    for k in [2_u32, 3] {
        filled(&disk, &db, k);
        disk.fill(false);
        assert!(committed_within(&db, k), "{k} committed once the disk has room");
    }
    assert_eq!(keys(&db), ["1", "2", "3"]);
}

/// Verifies: [DESIGN] RULES.md D3823. A database whose log failed on a
/// full disk closes, though no checkpoint could be taken, as a crash
/// leaves it, the disk still full. Its directory's lock is given up, so
/// another opens it once the disk has room, recovered from its log, its
/// commits kept and the one that failed not among them. Regression test
/// (R-TEST-7). Before, its close failed (SQLCODE -915) and left it open,
/// its directory locked while any handle of it lived.
#[test]
fn a_database_whose_log_failed_closes_and_gives_its_lock_up() {
    let (disk, fs) = disk();
    let (db, _) = opened(&fs, "MANUAL");
    insert(&db, 1).unwrap();
    let s = filled(&disk, &db, 2);
    db.close().unwrap();
    assert_eq!(exec(&s, "VALUES 1").err(), Some(Code::Api), "closed");
    disk.fill(false);
    let (again, how) = opened(&fs, "MANUAL");
    assert!(matches!(how, Opened::Recovered(_)), "{how:?}");
    assert_eq!(keys(&again), ["1"]);
    insert(&again, 2).unwrap();
    drop((s, db));
}

/// Verifies: [DESIGN] RULES.md D25, D3820. A checkpoint that fails on a
/// full disk is retried. If its log's sync failed, the database's changes
/// stopped; if a page's write failed, they go on. Either way, once the
/// disk has room, opened again if its changes stopped, it takes a commit
/// and checkpoints again, its rows kept.
#[test]
fn a_checkpoint_failed_on_a_full_disk_is_taken_once_there_is_room() {
    let (disk, fs) = disk();
    let (db, _) = opened(&fs, "MANUAL");
    insert(&db, 1).unwrap();
    disk.fill(true);
    assert!(db.checkpoint().is_err(), "no checkpoint on a full disk");
    let stopped = db.log_failure().is_some();
    disk.fill(false);
    assert_eq!(db.reopen_if_stopped().unwrap(), stopped, "opened again only if its changes stopped");
    insert(&db, 2).unwrap();
    db.checkpoint().unwrap();
    assert_eq!(keys(&db), ["1", "2"]);
}

/// Verifies: [DESIGN] RULES.md D3820, D3641. A database whose log's write a
/// storage limit refused (SQLSTATE 53100) stops its changes, as a full disk
/// stops them. While the limit leaves no room it is not opened again, the
/// try refused as the limit refuses, and once there is room it is opened
/// again in place and takes a commit.
#[test]
fn a_database_a_storage_limit_stopped_opens_again_once_there_is_room() {
    let disk = Arc::new(FullDisk::capped());
    let fs: Arc<dyn FileSystem> = disk.clone();
    let (db, _) = opened(&fs, "MANUAL");
    insert(&db, 1).unwrap();
    filled(&disk, &db, 2);
    assert_eq!(db.reopen_if_stopped().unwrap_err().sqlstate(), SqlState::DISK_FULL, "refused as the limit");
    disk.fill(false);
    assert!(db.reopen_if_stopped().unwrap());
    insert(&db, 2).unwrap();
    assert_eq!(keys(&db), ["1", "2"]);
}

/// Verifies: [DESIGN] RULES.md D3826. A database whose close is refused, a
/// transaction open, is closed as a crash leaves it by
/// `close_without_checkpoint` though that transaction and the handle live
/// on, and its directory's lock is free to take at once: another opens it,
/// recovered, the open transaction's row not among its rows. Asked again,
/// it changes nothing and is not refused.
#[test]
fn closing_without_a_checkpoint_gives_the_lock_up_whatever_the_state() {
    let (_disk, fs) = disk();
    let (db, _) = opened(&fs, "MANUAL");
    insert(&db, 1).unwrap();
    let open = db.session("APP");
    exec(&open, "INSERT INTO T VALUES (2)").unwrap();
    assert_eq!(db.close().err().map(|e| e.code), Some(Code::Api), "a transaction is open");
    db.close_without_checkpoint().unwrap();
    assert!(fs.lock(&Path::new(DIR).join(turborel::db::LOCK)).is_ok(), "the lock free at once");
    db.close_without_checkpoint().unwrap();
    let (again, how) = opened(&fs, "MANUAL");
    assert!(matches!(how, Opened::Recovered(_)), "{how:?}");
    assert_eq!(keys(&again), ["1"]);
    drop((open, db));
}
