//! The bytes a database's archive and backups hold, as
//! INFORMATION_SCHEMA.RETAINED_HISTORY counts them (RULES.md D2530,
//! D2531).

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::BackupOptions;
use turborel::threads::JobPolicy;
use turborel::value::Value;

use super::{base, dir_target, open};
use crate::common::{Scratch, number, rows};

/// RETAINED_HISTORY's rows as `user` sees them, each column as shown.
fn retained(db: &Database, user: &str) -> Vec<String> {
    let shown = "SELECT ARCHIVE_BYTES, BACKUP_BYTES, CHECKPOINT_BYTES, PAGE_VERSION_BYTES, TOTAL_BYTES \
                 FROM INFORMATION_SCHEMA.RETAINED_HISTORY";
    rows(&db.session(user), shown).unwrap()
}

/// The row RETAINED_HISTORY should show, walked afresh from the history
/// the views ARCHIVED_SEGMENTS and BACKUPS read whole.
fn walked(db: &Database) -> Vec<String> {
    let s = db.session("OWNER");
    let sum = |sql: &str| rows(&s, sql).unwrap()[0].parse::<u64>().unwrap();
    let archive = sum("SELECT COALESCE(SUM(BYTES), 0) FROM INFORMATION_SCHEMA.ARCHIVED_SEGMENTS");
    let backups = sum("SELECT COALESCE(SUM(BYTES), 0) FROM INFORMATION_SCHEMA.BACKUPS WHERE STATE = 'COMPLETED'");
    vec![format!("{archive},{backups},NULL,NULL,{}", archive + backups)]
}

/// Inserts row `k` into APP.T and commits.
fn commit_row(db: &Database, k: i64) {
    let s = db.session("APP");
    s.run(&format!("INSERT INTO T VALUES ({k}, 'r{k}')")).unwrap();
    s.run("COMMIT").unwrap();
}

/// `db` owned by OWNER, with M granted MONITOR and X granted
/// nothing.
fn users(db: &Database) {
    for user in ["OWNER", "M", "X"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    let owner = db.session("OWNER");
    owner.run("GRANT MONITOR TO M").unwrap();
    owner.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2530, D2531. RETAINED_HISTORY counts
/// the archive's segments and the backups completed as a walk of the whole
/// history does, at each step: archived, backed up, a segment removed past
/// the retention, and a backup found gone. It is so after the database
/// is closed, archiving as it closes, and opened again. A database in no
/// store counts no checkpoint or page version, the null value. The owner
/// and a user granted MONITOR see its row, and any other user none.
#[test]
fn the_archive_and_backups_are_counted_as_a_walk_finds() {
    let scratch = Scratch::new("retained-backups");
    let clock = Arc::new(FixedClock::at(1_000_000));
    let dir = scratch.path("db");
    let db = open(&dir, &clock);
    users(&db);
    assert_eq!(retained(&db, "OWNER"), ["0,0,NULL,NULL,0"], "a history of nothing");
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("ARCHIVE.TARGET", &Value::Char(dir_target(&scratch.path("archive")).into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    db.set_setting("ARCHIVE.RETENTION_SECONDS", &number(10)).unwrap();
    base(&db, 5);
    db.archive_now().unwrap();
    let archived = retained(&db, "OWNER");
    assert_eq!(archived, walked(&db));
    assert!(!archived[0].starts_with("0,"), "{archived:?}");
    clock.set(20_000_000);
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    assert_eq!(retained(&db, "OWNER"), walked(&db));
    commit_row(&db, 50);
    db.archive_now().unwrap();
    clock.set(40_000_000);
    commit_row(&db, 60);
    db.archive_now().unwrap();
    assert!(db.backup_history().unwrap().iter().any(|e| format!("{e:?}").starts_with("Removed")), "one removed");
    let pruned = retained(&db, "OWNER");
    assert_eq!(pruned, walked(&db), "past the retention");
    assert_eq!(retained(&db, "M"), pruned, "MONITOR's");
    assert_eq!(retained(&db, "X"), Vec::<String>::new(), "no row to another");
    db.close().unwrap();
    drop(db);
    let db = open(&dir, &clock);
    // The close archived its checkpoint's record as a segment of its own
    // (RULES.md D4150), so the history counts one more.
    assert_eq!(retained(&db, "OWNER"), walked(&db), "after an opening");
    std::fs::remove_dir_all(scratch.path("target")).unwrap();
    std::fs::create_dir_all(scratch.path("target")).unwrap();
    db.rescan_target(&location).unwrap();
    let gone = retained(&db, "OWNER");
    assert_eq!(gone, walked(&db), "a backup gone counts none");
    assert!(gone[0].split(',').nth(1) == Some("0"), "{gone:?}");
}
