//! A replica's database opened to follow from files a later checkpoint's
//! capture reached, as a crash after the capture was made durable and
//! before its image was recorded leaves them (RULES.md D57, D4040). The
//! changes between the two checkpoints are rows, definitions, a load's
//! groups and the build of an index of each built-in method.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::{FileSystem, OpenMode};
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::value::Value;

use super::keys;
use super::reopened::Given;
use crate::common::{exec, rows};
use crate::replicated_state::committed;

mod defined;
mod methods;

/// The directory each database is kept in.
const DIR: &str = "/db";
/// The names of the catalog's files begin so (`db/catalog_file.rs`).
const CATALOG: &str = "catalog.";

/// Copies the file at `path` of `from` into `to`, in place of any there.
/// Answers false, copying nothing, if `path` is a directory.
fn copy_file(from: &dyn FileSystem, to: &dyn FileSystem, path: &Path) -> bool {
    let Ok(file) = from.open(path, OpenMode::ReadOnly) else { return false };
    let mut bytes = vec![0_u8; usize::try_from(file.size().unwrap()).unwrap()];
    file.read_exact_at(&mut bytes, 0).unwrap();
    if to.exists(path).unwrap() {
        to.remove(path).unwrap();
    }
    to.open(path, OpenMode::CreateNew).unwrap().write_all_at(&bytes, 0).unwrap();
    true
}

/// Copies every file under `dir` of `from` into `to`, `dir` made there.
fn copied(from: &dyn FileSystem, to: &dyn FileSystem, dir: &Path) {
    to.create_dir_all(dir).unwrap();
    for entry in from.read_dir(dir).unwrap() {
        if !copy_file(from, to, &entry) {
            copied(from, to, &entry);
        }
    }
}

/// Whether `path` names one of the catalog's files.
fn of_catalog(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(CATALOG))
}

/// A database opened from `fs` to follow `log`, the replica's log its
/// files name, with no job run but when asked.
pub(super) fn opened(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> (Database, Lsn) {
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(fs, Path::new(DIR), &OpenOptions::default()).unwrap();
    (db, holds)
}

/// A replica's database at a new directory of `fs`, serving as primary
/// and logging to `log`.
pub(super) fn primary(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> Database {
    let (db, _) = opened(fs, log);
    db.promote(Arc::clone(log) as Arc<dyn Log>).unwrap();
    db
}

/// What a crash leaves of `primary`'s files in `fs` once it checkpoints,
/// runs `window` and checkpoints again, the second capture made durable
/// and its image not recorded. Those are the tables as the second left
/// them and the catalog as the first did.
pub(super) fn crashed_across(primary: &Database, fs: &Arc<dyn FileSystem>, window: impl FnOnce()) -> Arc<dyn FileSystem> {
    primary.checkpoint().unwrap();
    let imaged = MemoryFileSystem::new();
    copied(&**fs, &imaged, Path::new(DIR));
    window();
    primary.checkpoint().unwrap();
    let crashed = MemoryFileSystem::new();
    copied(&**fs, &crashed, Path::new(DIR));
    for catalog in crashed.read_dir(Path::new(DIR)).unwrap().into_iter().filter(|p| of_catalog(p)) {
        crashed.remove(&catalog).unwrap();
    }
    for catalog in imaged.read_dir(Path::new(DIR)).unwrap().into_iter().filter(|p| of_catalog(p)) {
        assert!(copy_file(&imaged, &crashed, &catalog));
    }
    Arc::new(crashed)
}

/// A database opened from `fs` to follow `log`, given every record after
/// where it holds it.
pub(super) fn followed(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> Database {
    let (db, holds) = opened(fs, log);
    let mut records = log.read_from(Lsn(holds.0 + 1));
    Standby::replay(&db, &mut records).unwrap();
    db
}

/// A database recovered from a copy of `fs` to serve, its log `log`.
pub(super) fn recovered(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> Database {
    let copy: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    copied(&**fs, &*copy, Path::new(DIR));
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    db.open_files(&copy, Path::new(DIR), &OpenOptions::default()).unwrap();
    db
}

/// The rows each of `queries` reads as `auth` of `db`.
pub(super) fn read(db: &Database, auth: &str, queries: &[String]) -> Vec<Vec<String>> {
    let s = db.session(auth);
    queries.iter().map(|q| rows(&s, q).unwrap_or_else(|e| panic!("{q}: {e:?}"))).collect()
}

/// Runs each of `statements` as `auth` of `db`, committing each.
pub(super) fn ran(db: &Database, auth: &str, statements: &[&str]) {
    let s = db.session(auth);
    for sql in statements {
        exec(&s, sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        s.commit().unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D57, D4040. A replica's database serving as
/// primary checkpoints with a transaction open, then checkpoints again
/// with another open and one committed between. Its files are taken as
/// the second checkpoint left its tables and the first its catalog, as a
/// crash after the second made its capture durable and before it recorded
/// its image leaves them. Both open transactions then commit. Opened from
/// those files to follow, given the log after where it holds it, the
/// database replays every commit and holds every row. Regression test
/// (R-TEST-7). It recovered from the first image alone and left in its
/// tables the version of the transaction open at the second, so the
/// replay of that transaction's commit was refused with SQLCODE -916, a
/// row's newest version being of a transaction open on a following
/// database, and the database never opened.
#[test]
fn a_following_database_whose_tables_are_past_its_image_replays_every_commit() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log = Arc::new(MemoryLog::new());
    let primary = primary(&fs, &log);
    primary.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V CHAR(6))").unwrap();
    committed(&primary, &["INSERT INTO T VALUES (1, 'one')"]);
    let early = primary.session("APP");
    exec(&early, "INSERT INTO T VALUES (2, 'two')").unwrap();
    let late = primary.session("APP");
    let crashed = crashed_across(&primary, &fs, || {
        exec(&late, "INSERT INTO T VALUES (3, 'three')").unwrap();
        exec(&late, "UPDATE T SET V = 'uno' WHERE K = 1").unwrap();
        committed(&primary, &["INSERT INTO T VALUES (4, 'four')"]);
    });
    late.commit().unwrap();
    early.commit().unwrap();
    let follower = followed(&crashed, &log);
    assert_eq!(keys(&follower), ["1", "2", "3", "4"]);
    let s = follower.session("APP");
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 1").unwrap(), ["uno   "]);
}
