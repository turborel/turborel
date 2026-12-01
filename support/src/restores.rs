//! Fixtures of restores to a target, through Turborel's public API alone
//! (RULES.md R-TEST-10). They make GitHub issue 79's sequence of backups,
//! rows and a restore point on a clock the test sets, and read what a
//! restored database holds. The program's tests use them, and so do the
//! core's integration tests, which include this file (`#[path]`), so it is
//! written once.
#![allow(
    clippy::unwrap_used,
    clippy::missing_panics_doc,
    clippy::arithmetic_side_effects,
    reason = "test code: a panic is a test failure (RULES.md R-TEST-4)"
)]

use std::path::Path;
use std::sync::Arc;

use turborel::clock::{Clock, FixedClock};
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::log::Lsn;
use turborel::value::{Decimal, Value};

/// Microseconds in a second.
pub const SECOND: i64 = 1_000_000;

/// The time of issue 79's sequence between restore point P and row 2.
pub const BETWEEN: i64 = 5 * SECOND;

/// What issue 79's sequence made.
#[derive(Debug, Clone)]
pub struct Made {
    /// The location of the backups' target.
    pub location: String,
    /// The location of the archive.
    pub archive: String,
    /// The ids of backups one and two.
    pub ids: [String; 2],
    /// Restore point P's position.
    pub point: Lsn,
}

/// The database in `dir` on the operating system's files, its clock
/// `clock`, checkpointed only when asked.
pub fn opened(dir: &Path, clock: &Arc<FixedClock>) -> Database {
    let db = Database::new();
    let shared: Arc<dyn Clock> = Arc::<FixedClock>::clone(clock);
    db.set_clock(shared).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(i128::from(i64::MAX), 0))).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
    db
}

/// Makes issue 79's sequence under `root`, the clock `clock` at each step's
/// second. Table APP.T is made, then backup one taken at 2, row 1
/// committed at 3, restore point P made at 4, row 2 committed at 6, backup
/// two taken at 7 and row 3 committed at 8, the log archived. `BETWEEN`
/// is between P and row 2.
pub fn made(root: &Path, clock: &Arc<FixedClock>) -> Made {
    clock.set(SECOND);
    let db = opened(&root.join("db"), clock);
    let at = |name: &str| format!("dir:{}", root.join(name).display());
    let (location, archive) = (at("backups"), at("archive"));
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (ID INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let backup = |label: &str| db.backup(&BackupOptions { location: location.clone(), incremental: None, label: label.into() }).unwrap().id;
    let row = |id: i64| {
        let s = db.session("APP");
        s.run(&format!("INSERT INTO T VALUES ({id})")).unwrap();
        s.run("COMMIT").unwrap();
    };
    clock.set(2 * SECOND);
    let one = backup("one");
    clock.set(3 * SECOND);
    row(1);
    clock.set(4 * SECOND);
    let point = db.create_restore_point("P").unwrap();
    clock.set(6 * SECOND);
    row(2);
    clock.set(7 * SECOND);
    let two = backup("two");
    clock.set(8 * SECOND);
    row(3);
    db.archive_now().unwrap();
    db.close().unwrap();
    Made { location, archive, ids: [one, two], point }
}

/// The ids of APP.T in the database restored into `dir`, in order.
pub fn held(dir: &Path, clock: &Arc<FixedClock>) -> Vec<String> {
    let db = opened(dir, clock);
    let mut ids = Vec::new();
    {
        let s = db.session("APP");
        let mut cursor = s.open_cursor("SELECT ID FROM T ORDER BY ID").unwrap();
        while let Some(row) = cursor.fetch().unwrap() {
            ids.extend(row.iter().map(ToString::to_string));
        }
    }
    db.close().unwrap();
    ids
}
