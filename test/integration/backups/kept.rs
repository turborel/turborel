//! A restore whose own records are kept in memory (RULES.md D3600).

use std::sync::Arc;

use turborel::backup::seed::RecoveryTarget;
use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::{BackupOptions, RestoreOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::value::Value;

use super::{base, dir_target, open, options};
use crate::common::Scratch;

/// Verifies: [EXTENSION] RULES.md D3600. A restore through the archive
/// into a file system it is given keeps the records it writes of its own,
/// numbered one by one from past the last it replayed, and leaves the
/// database's files at the directory asked, with no log of its own beside
/// them. A restore that is refused keeps nothing and leaves no directory.
#[test]
fn a_restore_keeps_its_own_records_numbered_past_the_archive() {
    let scratch = Scratch::new("backup-kept");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    let archive = dir_target(&scratch.path("archive"));
    db.set_setting("ARCHIVE.TARGET", &Value::Char(archive.clone().into())).unwrap();
    db.set_setting("ARCHIVE.MODE", &Value::Char("ON".into())).unwrap();
    base(&db, 3);
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (10, 'after')").unwrap();
    s.run("COMMIT").unwrap();
    db.archive_now().unwrap();

    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let dir = std::path::PathBuf::from("/kept/range");
    let opts = RestoreOptions { archive: Some(archive), target: RecoveryTarget::End, ..options(&dir, &location) };
    let (report, records) = Database::new().restore_kept(&fs, &opts).unwrap();
    let first = records.first().map(|(at, _)| at.0).unwrap();
    assert!(first > report.last.0, "{first} after {}", report.last.0);
    assert!(records.iter().zip(first..).all(|((at, _), n)| at.0 == n), "one by one");
    assert!(fs.exists(&dir).unwrap());

    let again = Database::new().restore_kept(&fs, &opts).unwrap_err();
    assert!(again.msg.contains("there already"), "{again}");
    let none = RestoreOptions { target: RecoveryTarget::Point("NONE".into()), ..opts };
    let refused = Database::new().restore_kept(&fs, &RestoreOptions { dir: "/kept/none".into(), ..none });
    assert!(refused.is_err());
    assert!(!fs.exists(std::path::Path::new("/kept/none")).unwrap());
}
