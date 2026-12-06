//! The examples of the statements of backups and of the Operator's
//! Guide's chapter on them, run as printed.

use std::sync::Arc;

use turborel::backup::DirectoryTarget;
use turborel::clock::{Clock, FixedClock};
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::disk::store::{StoreFileSystem, StoreOptions};

use super::Client;
use crate::common::Scratch;

/// The time the examples' clock shows, 2026-11-19 03:00:00 UTC, in
/// microseconds from the epoch.
const SHOWN_AT: i64 = 1_795_057_200_000_000;

/// A database kept in `scratch`, its clock fixed at `SHOWN_AT`, whose
/// owner is ANN, beside the user BOB.
fn kept(scratch: &Scratch) -> Database {
    kept_in(scratch, &(Arc::new(OsFileSystem) as Arc<dyn FileSystem>))
}

/// `kept`, its files in a store in `scratch`, a directory target, and its
/// cache of 16 MiB (RULES.md D1530).
fn kept_in_store(scratch: &Scratch) -> Database {
    std::fs::create_dir_all(scratch.path("store")).unwrap();
    let store = Arc::new(DirectoryTarget::new("dir:store", &scratch.path("store")).unwrap());
    let options = StoreOptions { cache_bytes: 16 << 20, local: Arc::new(OsFileSystem), budget: None };
    kept_in(scratch, &(Arc::new(StoreFileSystem::new(store, options).unwrap()) as Arc<dyn FileSystem>))
}

/// `kept`, its files in `fs`.
fn kept_in(scratch: &Scratch, fs: &Arc<dyn FileSystem>) -> Database {
    let db = Database::new();
    db.set_clock(Arc::new(FixedClock::at(SHOWN_AT)) as Arc<dyn Clock>).unwrap();
    db.open_files(fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.create_user("ANN", b"x").unwrap();
    db.create_user("BOB", b"x").unwrap();
    db.set_owner("ANN").unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D160, D164, D166. The examples
/// of BACKUP DATABASE, CREATE RESTORE POINT and RESCAN BACKUP TARGET run
/// as printed, by the database's owner, ANN, in one database kept in a
/// directory.
#[test]
fn the_backup_statement_examples_run_as_printed() {
    let scratch = Scratch::new("manual-backups");
    let db = kept(&scratch);
    let mut ann = Client::of(&db, "ANN");
    for page in ["sql/statements/backup-database.md", "sql/statements/create-restore-point.md", "sql/statements/rescan-backup-target.md"] {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D160, D163, D164, D2481. The
/// Operator's Guide's examples of backups, the archive, restore points
/// and the role BACKUP granted to BOB run as printed, by the database's
/// owner, ANN.
#[test]
fn the_backup_chapter_runs_as_printed() {
    let scratch = Scratch::new("manual-backup-chapter");
    let db = kept(&scratch);
    let mut ann = Client::of(&db, "ANN");
    assert!(ann.page("operator/10-backups.md") > 0, "it shows its examples' output");
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D1539, D1543. The examples of
/// CREATE DATABASE COPY and DROP DATABASE COPY, and the Operator's Guide's
/// chapter on stores and copies, run as printed, by the database's owner,
/// ANN, in a database kept in a store.
#[test]
fn the_copy_examples_run_as_printed() {
    let scratch = Scratch::new("manual-copies");
    let db = kept_in_store(&scratch);
    let mut ann = Client::of(&db, "ANN");
    for page in ["sql/statements/create-database-copy.md", "sql/statements/drop-database-copy.md"] {
        assert!(ann.page(page) > 0, "{page} shows its examples' output");
    }
    let scratch = Scratch::new("manual-store-chapter");
    let db = kept_in_store(&scratch);
    let mut ann = Client::of(&db, "ANN");
    assert!(ann.page("operator/12-stores.md") > 0, "it shows its examples' output");
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D3750. The examples of ALTER
/// RANGE run as printed, by the database's owner, ANN, on a database of no
/// cluster, which refuses the restore.
#[test]
fn the_range_restore_examples_run_as_printed() {
    let scratch = Scratch::new("manual-range-restore");
    let db = kept(&scratch);
    let mut ann = Client::of(&db, "ANN");
    assert!(ann.page("sql/statements/alter-range.md") > 0, "it shows its examples' output");
}
