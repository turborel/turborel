//! Long vectors kept as every value is (RULES.md D1608, vector_standard
//! R4.6). They survive a crash, through the checkpoint and the log, with an
//! index over them; a backup restores them; an export carries them to a
//! database following; and a standby replays them from the log.

use std::path::Path;
use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, OpenOptions, Opened, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;

use super::{contents, expected, got, literal, text};
use crate::backups::{dir_target, options, restored};
use crate::common::{Scratch, after_crash, os};

/// The dimensions of the column.
const DIMS: u32 = 1536;

/// Creates A.T (K INTEGER, V VECTOR(1536, FLOAT32)) in `db`, of rows 1 to
/// `n`, row k of vector k, committed.
fn filled(db: &Database, n: u64) {
    db.schema(&format!("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, V VECTOR({DIMS}, FLOAT32))")).unwrap();
    let a = db.session("A");
    for k in 1..=n {
        a.run(&format!("INSERT INTO T VALUES ({k}, '{}')", text(DIMS, k))).unwrap();
    }
    a.commit().unwrap();
}

/// What `contents` gives of rows 1 to `n`, row k of vector k.
fn first(n: u64) -> Vec<String> {
    expected(DIMS, &(1..=n).map(|k| (i64::try_from(k).unwrap(), k)).collect::<Vec<_>>())
}

/// A database of files in `dir`, opened on a file system that loses what
/// was not made durable when the database is dropped.
fn crashing(dir: &Path) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    (db, opened)
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.6, RULES.md D25, D1608.
/// Long vectors committed before a checkpoint and after it survive a
/// crash, an update after it too, recovered from the log, and a change not
/// committed does not. An HNSW index over them answers as an exact scan
/// after recovery.
///
/// Regression (RULES.md R-TEST-7). Their rows were refused with SQLCODE
/// -900.
#[test]
fn long_vectors_survive_a_crash_d1608() {
    let scratch = Scratch::new("long-vectors-crash");
    let dir = scratch.path("db");
    let (db, _) = crashing(&dir);
    filled(&db, 6);
    let a = db.session("A");
    a.run("CREATE INDEX T_V ON T (V) USING hnsw WITH (HNSW.METRIC = EUCLIDEAN, HNSW.EF_SEARCH = 100)").unwrap();
    a.commit().unwrap();
    db.checkpoint().unwrap();
    a.run(&format!("INSERT INTO T VALUES (7, '{}')", text(DIMS, 7))).unwrap();
    a.run(&format!("UPDATE T SET V = '{}' WHERE K = 2", text(DIMS, 20))).unwrap();
    a.commit().unwrap();
    let open = db.session("A");
    open.run(&format!("INSERT INTO T VALUES (8, '{}')", text(DIMS, 8))).unwrap();
    drop((a, db));
    let (recovered, opened) = crashing(&dir);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    let a = recovered.session("A");
    let mut kept = first(7);
    kept[1] = format!("2,{}", text(DIMS, 20));
    assert_eq!(contents(&a, "T"), kept);
    let nearest = |fetch: &str| {
        format!("SELECT K FROM T ORDER BY L2_DISTANCE(V, {}) FETCH {fetch} FIRST 3 ROWS ONLY", literal(DIMS, "FLOAT32", 20))
    };
    assert_eq!(got(&a, &nearest("APPROX")), got(&a, &nearest("EXACT")));
    assert_eq!(got(&a, &nearest("APPROX")).first().map(String::as_str), Some("2"));
    drop(open);
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.6, RULES.md D160, D162,
/// D1608. A full backup of a table of long vectors restores them as they
/// were committed before it, and a row inserted after is not restored.
///
/// Regression (RULES.md R-TEST-7). Their rows were refused with SQLCODE
/// -900.
#[test]
fn a_backup_restores_long_vectors_d1608() {
    let scratch = Scratch::new("long-vectors-backup");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = crate::backups::open(&scratch.path("db"), &clock);
    filled(&db, 5);
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    db.session("A").run(&format!("INSERT INTO T VALUES (6, '{}')", text(DIMS, 6))).unwrap();
    let back = restored(&options(&scratch.path("back"), &location), &clock);
    assert_eq!(contents(&back.session("A"), "T"), first(5));
    back.close().unwrap();
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.6, RULES.md D57, D1608. A
/// database's export carries its long vectors, kept out of line in its
/// data file, to a database following, which installs it and reads them
/// as the exporter does.
///
/// Regression (RULES.md R-TEST-7). Their rows were refused with SQLCODE
/// -900.
#[test]
fn an_export_carries_long_vectors_d1608() {
    let scratch = Scratch::new("long-vectors-export");
    let source = Database::new();
    source.open_files(&os(), &scratch.path("source"), &OpenOptions::default()).unwrap();
    filled(&source, 5);
    source.checkpoint().unwrap();
    let export = source.export().unwrap();
    let follower = Database::new();
    follower.open_following(&os(), &scratch.path("follower"), &OpenOptions::default()).unwrap();
    Standby::import(&follower, export).unwrap();
    assert_eq!(contents(&follower.session("A"), "T"), first(5));
    follower.close().unwrap();
    source.close().unwrap();
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.6, RULES.md D57, D1608. A
/// standby given the records of a primary's log holds the long vectors the
/// primary committed, an update and a delete among them, and none of a
/// transaction rolled back.
///
/// Regression (RULES.md R-TEST-7). Their rows were refused with SQLCODE
/// -900.
#[test]
fn a_standby_replays_long_vectors_d1608() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    filled(&primary, 4);
    let a = primary.session("A");
    a.run(&format!("UPDATE T SET V = '{}' WHERE K = 2", text(DIMS, 20))).unwrap();
    a.run("DELETE FROM T WHERE K = 3").unwrap();
    a.commit().unwrap();
    a.run(&format!("INSERT INTO T VALUES (9, '{}')", text(DIMS, 9))).unwrap();
    a.rollback().unwrap();
    let standby = Database::new();
    standby.set_log(Arc::new(MemoryLog::new())).unwrap();
    Standby::replay(&standby, &mut log.read_from(Lsn(0))).unwrap();
    let shown = contents(&standby.session("A"), "T");
    assert_eq!(shown, contents(&a, "T"));
    assert_eq!(shown, expected(DIMS, &[(1, 1), (2, 20), (4, 4)]));
}
