//! Restores into a store (RULES.md D162, D3591). A backup of a database
//! kept in its directory is restored into a space of a store, by a
//! restoring database whose STORAGE.STORE names it, and opened from the
//! store alone. A restore over a database there is refused, and one that
//! fails part way leaves nothing of the directory in the store.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::BackupOptions;
use turborel::disk::store::space_name;
use turborel::error::{Code, SqlState};
use turborel::value::Value;

use super::{fs_of, store_at};
use crate::backups::{base, contents, dir_target, open, open_on, options};
use crate::common::Scratch;

/// A database that restores into the store at `location`, its clock
/// `clock`.
fn restorer(location: &str, clock: &Arc<FixedClock>) -> Database {
    let db = Database::new();
    db.set_clock(Arc::clone(clock) as Arc<dyn turborel::clock::Clock>).unwrap();
    db.set_setting("STORAGE.STORE", &Value::Char(location.into())).unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md D162, D3591, a fixed defect. A full
/// backup of a database kept in its directory is restored into a store,
/// whose space of the directory then holds the database, opened from the
/// store with the rows committed before the backup. Before the fix the
/// restore made its files in a staging directory of no space the store
/// held open, and failed at the first, with SQLCODE -915, so this failed.
/// A restore over the database is refused with SQLCODE -910, the database
/// kept.
#[test]
fn a_backup_is_restored_into_a_store() {
    let scratch = Scratch::new("store-restore");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    base(&db, 20);
    let backups = dir_target(&scratch.path("backups"));
    db.backup(&BackupOptions { location: backups.clone(), ..BackupOptions::default() }).unwrap();
    let store = store_at(&scratch, "store");
    let location = dir_target(&scratch.path("store"));
    let into = scratch.path("restored");
    let report = restorer(&location, &clock).restore(&options(&into, &backups)).unwrap();
    assert!(report.timeline > 1, "{report:?}");
    let back = open_on(&fs_of(&store), &into, &clock);
    assert_eq!(contents(&back), (0..20).map(|k| format!("{k},v{k:0>120}")).collect::<Vec<_>>());
    back.close().unwrap();
    let refused = restorer(&location, &clock).restore(&options(&into, &backups)).unwrap_err();
    assert_eq!(refused.code, Code::Api, "{refused}");
    assert!(refused.msg.contains("there already"), "{refused}");
    assert_eq!(contents(&open_on(&fs_of(&store), &into, &clock)).len(), 20, "the database is kept");
}

/// Verifies: [EXTENSION] RULES.md D161, D3591. A restore into a store from
/// a backup whose files are damaged fails with SQLSTATE TBB01, after its
/// space was marked and claimed, and leaves no object of the directory in
/// the store. A restore from a sound backup into the same directory then
/// succeeds.
#[test]
fn a_restore_into_a_store_that_fails_leaves_nothing() {
    let scratch = Scratch::new("store-restore-failed");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    base(&db, 20);
    let (sound, damaged) = (scratch.path("sound"), scratch.path("damaged"));
    db.backup(&BackupOptions { location: dir_target(&sound), ..BackupOptions::default() }).unwrap();
    let report = db.backup(&BackupOptions { location: dir_target(&damaged), ..BackupOptions::default() }).unwrap();
    let data = damaged.join("backups").join(&report.id).join("files").join("data");
    let mut bytes = std::fs::read(&data).unwrap();
    let middle = bytes.len() >> 1;
    bytes[middle] ^= 0x40;
    std::fs::write(&data, bytes).unwrap();
    let store = store_at(&scratch, "store");
    let location = dir_target(&scratch.path("store"));
    let into = scratch.path("restored");
    let failed = restorer(&location, &clock).restore(&options(&into, &dir_target(&damaged))).unwrap_err();
    assert_eq!(failed.sqlstate(), SqlState::BACKUP_DAMAGED, "{failed}");
    let prefix = format!("{}/", space_name(&into));
    assert_eq!(store.list(&prefix).unwrap(), Vec::<String>::new(), "nothing of the directory is left");
    restorer(&location, &clock).restore(&options(&into, &dir_target(&sound))).unwrap();
    assert_eq!(contents(&open_on(&fs_of(&store), &into, &clock)).len(), 20);
}
