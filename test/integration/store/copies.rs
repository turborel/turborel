//! Copies of a database on a store, made as of a point (RULES.md D1537 to
//! D1543).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use turborel::backup::BackupTarget;
use turborel::backup::seed::RecoveryTarget;
use turborel::backup::timeline::history_name;
use turborel::db::Database;
use turborel::db::backup::CopyOptions;
use turborel::error::{Code, SqlState};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use super::faults::FaultStore;
use super::{as_owner, base, fs_of, objects_of, opened, owned, state, store_at};
use crate::common::Scratch;
use crate::database::rows;

/// Sets STORAGE.RETAIN_SECONDS of `db` to `seconds`.
fn retain(db: &Database, seconds: i128) {
    db.set_setting("STORAGE.RETAIN_SECONDS", &Value::Exact(Decimal::new(seconds, 0))).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D1538, D1540, D1543. A copy made by
/// CREATE DATABASE COPY reads the parent as it was then. The parent's
/// later changes do not show through, and the copy's own changes do not
/// reach the parent. The copy never writes an object of the parent's:
/// the parent's objects, the parent closed, are the same after the copy
/// has run, changed and checkpointed.
#[test]
fn a_copy_is_the_parent_as_of_its_point_and_apart_from_it() {
    let scratch = Scratch::new("copy-apart");
    let store = store_at(&scratch, "store");
    let (dir, copy) = (scratch.path("db"), scratch.path("copy"));
    let db = opened(&fs_of(&store), &dir);
    base(&db, 500);
    owned(&db);
    let then = state(&db);
    as_owner(&db, &format!("CREATE DATABASE COPY '{}'", copy.display())).unwrap();
    db.session("APP").run("UPDATE T SET V = V + 1000").unwrap();
    db.session("APP").commit().unwrap();
    db.checkpoint().unwrap();
    let parent_after = state(&db);
    db.close().unwrap();
    drop(db);
    let parent_objects = objects_of(&*store, &dir);
    let c = opened(&fs_of(&store), &copy);
    assert_eq!(state(&c), then, "the parent as of the point");
    c.session("APP").run("DELETE FROM T WHERE K < 100").unwrap();
    c.session("APP").commit().unwrap();
    c.checkpoint().unwrap();
    let copy_after = state(&c);
    c.close().unwrap();
    drop(c);
    assert_eq!(objects_of(&*store, &dir), parent_objects, "the copy wrote nothing of the parent's");
    let db = opened(&fs_of(&store), &dir);
    assert_eq!(state(&db), parent_after);
    let c = opened(&fs_of(&store), &copy);
    assert_eq!(state(&c), copy_after);
    assert_ne!(copy_after, parent_after);
}

/// Verifies: [EXTENSION] RULES.md D1538, D1542, D1545. With checkpoints
/// kept for an hour, a copy is made as of a log position, a restore point
/// and a commit time, each before a later commit and a later checkpoint.
/// Each holds the rows committed by its point and none after. A point no
/// kept checkpoint and log reach is refused with SQLSTATE TBB02.
#[test]
fn a_copy_is_made_as_of_a_position_a_point_or_a_time() {
    let scratch = Scratch::new("copy-points");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let db = opened(&fs_of(&store), &dir);
    retain(&db, 3_600);
    base(&db, 10);
    owned(&db);
    db.checkpoint().unwrap();
    db.session("APP").run("INSERT INTO T VALUES (100, 100, 'two')").unwrap();
    db.session("APP").commit().unwrap();
    let at = db.create_restore_point("TWO").unwrap();
    let expected = state(&db);
    let created = rows(&db.session("OWNER"), "SELECT CAST(CREATED AS TIMESTAMP(6)) FROM INFORMATION_SCHEMA.RESTORE_POINTS").unwrap();
    std::thread::sleep(Duration::from_millis(5));
    db.session("APP").run("INSERT INTO T VALUES (200, 200, 'three')").unwrap();
    db.session("APP").commit().unwrap();
    db.checkpoint().unwrap();
    let points = [format!("AS OF POSITION {}", at.0), "AS OF RESTORE POINT TWO".to_owned(), format!("AS OF TIMESTAMP '{}'", created[0])];
    for (n, point) in points.iter().enumerate() {
        let copy = scratch.path(&format!("copy{n}"));
        as_owner(&db, &format!("CREATE DATABASE COPY '{}' {point}", copy.display())).unwrap();
        let c = opened(&fs_of(&store), &copy);
        assert_eq!(state(&c), expected, "{point}");
    }
    let refused = as_owner(&db, &format!("CREATE DATABASE COPY '{}' AS OF POSITION 0", scratch.path("none").display())).unwrap_err();
    assert_eq!(refused.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "{refused}");
    let refused = db.create_copy(&CopyOptions { dir: scratch.path("none"), target: RecoveryTarget::Point("NONE".into()) }).unwrap_err();
    assert_eq!(refused.sqlstate(), SqlState::RECOVERY_TARGET_NOT_REACHED, "{refused}");
}

/// Verifies: [EXTENSION] RULES.md D1543. The statements of copies are the
/// owner's alone (SQLCODE -104), outside a transaction (-917), of a
/// database on a store (-910); a timestamp string that writes no timestamp
/// is refused (-301). INFORMATION_SCHEMA.DATABASE_COPIES shows the owner
/// the copy, settled once opened, and a non-owner nothing. DROP DATABASE
/// COPY removes every object of the copy's and its row, and refuses what
/// is no copy.
#[test]
fn the_statements_of_copies_are_the_owner_s() {
    let scratch = Scratch::new("copy-statements");
    let store = store_at(&scratch, "store");
    let (dir, copy) = (scratch.path("db"), scratch.path("copy"));
    let db = opened(&fs_of(&store), &dir);
    base(&db, 5);
    owned(&db);
    let create = format!("CREATE DATABASE COPY '{}'", copy.display());
    assert_eq!(db.session("APP").run(&create).unwrap_err().code, Code::Privilege);
    let s = db.session("OWNER");
    rows(&s, "SELECT COUNT(*) FROM INFORMATION_SCHEMA.DATABASE_COPIES").unwrap();
    assert_eq!(s.run(&create).unwrap_err().code, Code::TransactionState);
    s.rollback().unwrap();
    let bad = format!("CREATE DATABASE COPY '{}' AS OF TIMESTAMP 'soon'", copy.display());
    assert_eq!(as_owner(&db, &bad).unwrap_err().code, Code::Data);
    as_owner(&db, &create).unwrap();
    let shown = "SELECT TRIM(COPY_LOCATION), TRIM(SETTLED) FROM INFORMATION_SCHEMA.DATABASE_COPIES";
    let name = copy.display().to_string();
    assert_eq!(rows(&db.session("OWNER"), shown).unwrap(), [format!("{name},NO")]);
    assert_eq!(rows(&db.session("APP"), shown).unwrap(), Vec::<String>::new(), "a non-owner sees none");
    let c = opened(&fs_of(&store), &copy);
    assert_eq!(rows(&c.session("OWNER"), shown).unwrap(), [format!("{name},YES")], "a copy shows what it is a copy of");
    drop(c);
    assert_eq!(rows(&db.session("OWNER"), shown).unwrap(), [format!("{name},YES")]);
    as_owner(&db, &format!("DROP DATABASE COPY '{name}'")).unwrap();
    assert_eq!(objects_of(&*store, &copy), Vec::new());
    assert_eq!(rows(&db.session("OWNER"), shown).unwrap(), Vec::<String>::new());
    assert_eq!(as_owner(&db, &format!("DROP DATABASE COPY '{name}'")).unwrap_err().code, Code::Api);
    let plain = Database::new();
    plain.open_files(&crate::database::os(), &scratch.path("plain"), &turborel::db::OpenOptions::default()).unwrap();
    base(&plain, 1);
    owned(&plain);
    assert_eq!(as_owner(&plain, &create).unwrap_err().code, Code::Api);
}

/// The bytes the copy of a database of `n` rows reads from its store as it
/// is first opened, the changes its making puts, and the bytes of the
/// parent's objects.
fn copy_costs(scratch: &Scratch, n: i64) -> (u64, u64, u64) {
    let inner = store_at(scratch, &format!("store{n}"));
    let (dir, copy) = (scratch.path(&format!("db{n}")), scratch.path(&format!("copy{n}")));
    let db = opened(&fs_of(&inner), &dir);
    base(&db, n);
    db.close().unwrap();
    drop(db);
    let counted = FaultStore::new(Arc::clone(&inner));
    let store: Arc<dyn BackupTarget> = counted.clone();
    let db2 = opened(&fs_of(&store), &dir);
    let (opened_changes, _, _) = counted.counts();
    db2.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
    let (made, _, _) = counted.counts();
    let bytes = objects_of(&*inner, &dir).iter().map(|(_, b)| u64::try_from(b.len()).unwrap_or(u64::MAX)).sum();
    let reading = FaultStore::new(Arc::clone(&inner));
    let store: Arc<dyn BackupTarget> = reading.clone();
    let c = opened(&fs_of(&store), &copy);
    let (_, _, read) = reading.counts();
    assert_eq!(state(&c)[0], format!("{n},{},{}", (n * (n - 1)).div_euclid(2), n - 1));
    (read, made - opened_changes, bytes)
}

/// Verifies: [EXTENSION] RULES.md D1540, D1543. Making a copy puts as few
/// objects for a large database as for a small one, and opening it reads
/// a bounded part of the store: far less than the parent's objects, and
/// about what a copy of a small one reads. Its files are the parent's,
/// shared, read as they are needed.
#[test]
fn a_copy_of_a_large_database_opens_as_a_small_one_does() {
    let scratch = Scratch::new("copy-bounded");
    let (small_read, small_made, _) = copy_costs(&scratch, 100);
    let (large_read, large_made, large_bytes) = copy_costs(&scratch, 40_000);
    assert!(large_made <= small_made + 4, "puts {large_made} against {small_made}");
    assert!(large_read * 4 < large_bytes, "read {large_read} of {large_bytes}");
    assert!(large_read <= small_read * 4 + (1 << 20), "read {large_read} against {small_read}");
}

/// Verifies: [EXTENSION] RULES.md D1539, D1541, D1543. A copy of a copy
/// reads its parent's changes as of its point, over the first parent's
/// files. A copy that has copies is not dropped, and once its copy is
/// dropped it is; each copy dropped leaves no object.
#[test]
fn copies_of_copies() {
    let scratch = Scratch::new("copy-of-copy");
    let store = store_at(&scratch, "store");
    let (dir, one, two) = (scratch.path("db"), scratch.path("one"), scratch.path("two"));
    let db = opened(&fs_of(&store), &dir);
    base(&db, 50);
    owned(&db);
    as_owner(&db, &format!("CREATE DATABASE COPY '{}'", one.display())).unwrap();
    let c1 = opened(&fs_of(&store), &one);
    c1.session("APP").run("INSERT INTO T VALUES (500, 500, 'one')").unwrap();
    c1.session("APP").commit().unwrap();
    let at_two = state(&c1);
    as_owner(&c1, &format!("CREATE DATABASE COPY '{}'", two.display())).unwrap();
    c1.session("APP").run("DELETE FROM T").unwrap();
    c1.session("APP").commit().unwrap();
    let c2 = opened(&fs_of(&store), &two);
    assert_eq!(state(&c2), at_two);
    assert_eq!(as_owner(&db, &format!("DROP DATABASE COPY '{}'", one.display())).unwrap_err().code, Code::Api, "it has copies");
    c2.close().unwrap();
    drop(c2);
    as_owner(&c1, &format!("DROP DATABASE COPY '{}'", two.display())).unwrap();
    c1.close().unwrap();
    drop(c1);
    as_owner(&db, &format!("DROP DATABASE COPY '{}'", one.display())).unwrap();
    assert!(objects_of(&*store, &one).is_empty() && objects_of(&*store, &two).is_empty());
    assert_eq!(state(&db)[0], "50,1225,49");
}

/// Verifies: [EXTENSION] RULES.md D1541. Versions nothing reads are swept.
/// A copy's checkpoint is kept through many checkpoints that rewrite every
/// row, and the copy opens whole after. Dropped, its objects go, and after
/// two more checkpoints each place of the parent's files keeps at most two
/// versions, the newest checkpoint's and the last sync's, and fewer
/// objects than while the copy held its own.
#[test]
fn versions_no_copy_reads_are_swept() {
    let scratch = Scratch::new("copy-sweep");
    let store = store_at(&scratch, "store");
    let (dir, copy) = (scratch.path("db"), scratch.path("copy"));
    let db = opened(&fs_of(&store), &dir);
    base(&db, 2_000);
    db.checkpoint().unwrap();
    let rewrite = |db: &Database, by: i64| {
        let s = db.session("APP");
        s.run(&format!("UPDATE T SET V = V + {by}")).unwrap();
        s.commit().unwrap();
        db.checkpoint().unwrap();
    };
    rewrite(&db, 1);
    db.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
    let then = state(&db);
    for _ in 0..8 {
        rewrite(&db, 1);
    }
    let pinned = objects_of(&*store, &dir).len();
    let c = opened(&fs_of(&store), &copy);
    assert_eq!(state(&c), then, "the pinned checkpoint's objects were kept");
    drop(c);
    db.drop_copy(&copy).unwrap();
    rewrite(&db, 1);
    rewrite(&db, 1);
    let last = objects_of(&*store, &dir).len();
    assert!(versions_at_most(&store, &dir, 2), "a place keeps the newest checkpoint's version and the last's alone");
    assert!(pinned > last, "{pinned} pinned, {last} after");
    assert_eq!(objects_of(&*store, &copy).len(), 0);
}

/// Verifies: [EXTENSION] RULES.md D1541. Sweeps racing copies made and
/// opened take nothing a copy reads. While a thread rewrites every row and
/// checkpoints, each copy made is opened and holds one state of the
/// parent's: every row of one V, no lower than the copy before's.
#[test]
fn sweeps_racing_open_copies_take_nothing_they_read() {
    let scratch = Scratch::new("copy-race");
    let store = store_at(&scratch, "store");
    let dir = scratch.path("db");
    let db = Arc::new(opened(&fs_of(&store), &dir));
    base(&db, 300);
    db.session("APP").run("UPDATE T SET V = 0").unwrap();
    db.session("APP").commit().unwrap();
    let writer = {
        let db = Arc::clone(&db);
        std::thread::spawn(move || {
            for _ in 0..25 {
                db.session("APP").run("UPDATE T SET V = V + 1").unwrap();
                db.session("APP").commit().unwrap();
                db.checkpoint().unwrap();
            }
        })
    };
    let mut last = 0;
    for n in 0..6 {
        let copy = scratch.path(&format!("copy{n}"));
        db.create_copy(&CopyOptions { dir: copy.clone(), target: RecoveryTarget::End }).unwrap();
        let c = opened(&fs_of(&store), &copy);
        let seen = rows(&c.session("APP"), "SELECT MIN(V), MAX(V), COUNT(*) FROM T").unwrap();
        let parts: Vec<i64> = seen[0].split(',').map(|v| v.parse().unwrap()).collect();
        assert_eq!((parts[0], parts[2]), (parts[1], 300), "one state: {seen:?}");
        assert!(parts[0] >= last, "{seen:?} after {last}");
        last = parts[0];
        drop(c);
        db.drop_copy(&copy).unwrap();
    }
    writer.join().unwrap();
}

/// Whether no chunk or leaf of `dir`'s files has more than `most` versions
/// in `store`.
fn versions_at_most(store: &Arc<dyn BackupTarget>, dir: &Path, most: usize) -> bool {
    let mut at: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for (name, _) in objects_of(&**store, dir) {
        if (name.contains("/-c/") || name.contains("/-l/"))
            && let Some((place, _)) = name.rsplit_once('.')
        {
            let n = at.entry(place.to_owned()).or_default();
            *n = n.saturating_add(1);
        }
    }
    at.values().all(|&n| n <= most)
}

/// Verifies: [EXTENSION] RULES.md D1597, D1538, D1592. A copy of a database
/// that archives claims its timeline in the archive as it is made, the
/// history written there. Its first opening records the lineage its making
/// claimed, so it archives there under its own claim.
#[test]
fn a_copy_archives_under_the_timeline_its_making_claimed() {
    let scratch = Scratch::new("copy-archives");
    let store = store_at(&scratch, "store");
    let (dir, copy, archive) = (scratch.path("db"), scratch.path("copy"), scratch.path("archive"));
    let db = opened(&fs_of(&store), &dir);
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(format!("dir:{}", archive.display()).into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    base(&db, 10);
    owned(&db);
    db.archive_now().unwrap();
    as_owner(&db, &format!("CREATE DATABASE COPY '{}'", copy.display())).unwrap();
    assert!(archive.join(history_name(2)).exists(), "the making claimed timeline 2");
    db.close().unwrap();
    drop(db);
    let c = opened(&fs_of(&store), &copy);
    c.set_job_policy(JobPolicy::Manual).unwrap();
    assert_eq!(c.setting("ARCHIVE.TIMELINE").unwrap().to_string(), "2");
    c.session("APP").run("INSERT INTO T VALUES (100, 100, 'c')").unwrap();
    c.session("APP").commit().unwrap();
    assert!(c.archive_now().unwrap().is_some(), "the copy archives under its claim");
}
