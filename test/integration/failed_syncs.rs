//! A database whose sync fails as a page cache may fail one, forgetting
//! the pages it was writing while it still reads them, so a later sync
//! succeeds without them (RULES.md D25, D4320). The database is opened
//! again in place, or by a program started again over the same cache. It
//! goes on to commit and checkpoint, and then the power fails. Opened once
//! more, it must open, and hold every commit it acknowledged.
//!
//! The rows are wider than a page, and the catalog's remark too, so a
//! record whose sync failed has pages that no record after it writes. The
//! log's segments hold a few rows each where a checkpoint is to remove
//! those its image no longer needs.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened};
use turborel::disk::io::FileSystem;
use turborel::value::Value;

use crate::common::{number, rows};
use forgetful::{Crash, ForgetfulFileSystem};

/// A file system whose failed sync forgets, written once in `support/`
/// (RULES.md R-TEST-10).
#[path = "../../support/src/forgetful.rs"]
pub(crate) mod forgetful;

/// Where each test keeps its database.
const DIR: &str = "/db";

/// The characters of a row's value, more than a page, so its commit
/// record spans pages.
const WIDE: usize = 6000;

/// The characters of the remark on T, so the catalog's records span pages.
const REMARK: usize = 9000;

/// The bytes of a log segment, a few rows each, so a checkpoint removes
/// the segments its image no longer needs and an older image would.
const SEGMENT: i64 = 16_384;

/// The most syncs the sweep fails, one run each, past any the workload
/// makes.
const MOST_SYNCS: usize = 400;

/// How a database whose sync failed is opened again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Again {
    /// In place, if its changes stopped (`Database::reopen_if_stopped`).
    InPlace,
    /// Closed as a crash leaves it, and opened by a new handle over the
    /// same cache, as a program started again opens it.
    Restarted,
}

/// A database over a forgetful file system, and the keys it was asked to
/// commit and acknowledged.
struct Run {
    fs: Arc<ForgetfulFileSystem>,
    db: Database,
    tried: BTreeSet<u32>,
    acknowledged: BTreeSet<u32>,
}

/// Text of `len` letters drawn from `seed`, so no encoding makes it
/// shorter than a page.
fn text(seed: u32, len: usize) -> String {
    let mut x = u64::from(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            char::from(b'a' + (x % 26) as u8)
        })
        .collect()
}

/// The database in `DIR` of `fs`, opened with its jobs run by hand, and
/// how it opened. T is made, with its remark, in one created, of log
/// segments of `segment` bytes if given.
fn open(fs: &Arc<ForgetfulFileSystem>, segment: Option<i64>) -> (Database, Opened) {
    let files: Arc<dyn FileSystem> = fs.clone();
    let db = Database::new();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    if let Some(bytes) = segment {
        db.set_setting("LOG.SEGMENT_BYTES", &number(bytes)).unwrap();
    }
    let opened = db.open_files(&files, Path::new(DIR), &OpenOptions::default()).unwrap_or_else(|e| panic!("it opens: {e}"));
    if opened == Opened::Created {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V VARCHAR(8000))").unwrap();
        let s = db.session("APP");
        s.run(&format!("COMMENT ON TABLE T IS '{}'", text(0, REMARK))).unwrap();
        s.commit().unwrap();
    }
    (db, opened)
}

impl Run {
    /// A database created over a new forgetful file system, of log
    /// segments of `segment` bytes if given.
    fn new(segment: Option<i64>) -> Run {
        let fs = Arc::new(ForgetfulFileSystem::new());
        let (db, _) = open(&fs, segment);
        Run { fs, db, tried: BTreeSet::new(), acknowledged: BTreeSet::new() }
    }

    /// Inserts `k` with a wide value and commits it, as `again` says to
    /// open the database again if it fails.
    fn insert(&mut self, k: u32, again: Again) {
        self.tried.insert(k);
        let s = self.db.session("APP");
        let done = s.run(&format!("INSERT INTO T VALUES ({k}, '{}')", text(k, WIDE))).and_then(|_| s.commit());
        drop(s);
        match done {
            Ok(()) => {
                self.acknowledged.insert(k);
            }
            Err(_) => self.again(again),
        }
    }

    /// Takes a checkpoint, as `again` says to open the database again if
    /// it fails.
    fn checkpoint(&mut self, again: Again) {
        if self.db.checkpoint().is_err() {
            self.again(again);
        }
    }

    /// Opens the database again after a failure, as `again` says. In place
    /// it is opened again only if its changes stopped.
    fn again(&mut self, again: Again) {
        match again {
            Again::InPlace => {
                if self.db.log_failure().is_some() {
                    assert!(self.db.reopen_if_stopped().unwrap(), "opened again in place");
                }
            }
            Again::Restarted => {
                self.db.close_without_checkpoint().unwrap();
                self.db = open(&self.fs, None).0;
            }
        }
    }

    /// The power fails, losing what was not durable, each page a failed
    /// sync lost read as `crash` says, and the database is opened again.
    /// It must open and hold every key it acknowledged, and none it was
    /// not asked to commit.
    fn crash_and_check(self, crash: Crash, what: &str) {
        let Run { fs, db, tried, acknowledged } = self;
        db.close_without_checkpoint().unwrap();
        drop(db);
        fs.crash(crash).unwrap();
        let files: Arc<dyn FileSystem> = fs.clone();
        let again = Database::new();
        if let Err(e) = again.open_files(&files, Path::new(DIR), &OpenOptions::default()) {
            panic!("{what}, {crash:?}: the database does not open: {e}");
        }
        let held: BTreeSet<u32> = rows(&again.session("APP"), "SELECT K FROM T").unwrap().iter().map(|k| k.parse().unwrap()).collect();
        let lost: Vec<&u32> = acknowledged.difference(&held).collect();
        assert!(lost.is_empty(), "{what}, {crash:?}: acknowledged commits lost {lost:?}, held {held:?}");
        assert!(held.is_subset(&tried), "{what}, {crash:?}: held {held:?}, asked for {tried:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D25, D4320, a commit in doubt. A commit
/// whose log sync failed, its record wider than a page, is in doubt. The
/// database is opened again in place, or by a new handle over the same
/// cache, and recovery reads the record through the cache. A commit after
/// it is acknowledged, its sync writing its own pages and not the record's
/// first. After a power loss the database opens with the commit
/// acknowledged after the failure.
/// Regression test (R-TEST-7). Before, the open took the record read
/// through the cache as durable and appended after it. Its pages lost read
/// as an interrupted write, and the log was cut there, losing the commit
/// acknowledged after it.
#[test]
fn a_commit_after_a_failed_log_sync_outlives_a_power_loss() {
    for again in [Again::InPlace, Again::Restarted] {
        for crash in [Crash::Zeros, Crash::Older] {
            let mut run = Run::new(None);
            run.insert(1, again);
            run.checkpoint(again);
            run.fs.fail_sync("/log/", 0);
            run.insert(2, again);
            assert!(!run.fs.armed() && !run.acknowledged.contains(&2), "the commit of 2 failed");
            run.insert(3, again);
            assert!(run.acknowledged.contains(&3), "{again:?}: 3 acknowledged");
            run.crash_and_check(crash, &format!("{again:?}"));
        }
    }
}

/// Verifies: [DESIGN] RULES.md D25, D4320. A checkpoint whose catalog
/// record's sync failed, the record wider than a page, fails. The program
/// is started again over the same cache, and the catalog opens by the
/// record read through it. Commits and a checkpoint follow, acknowledged.
/// After a power loss the database opens with every commit acknowledged.
/// Regression test (R-TEST-7). Before, the open took the record read
/// through the cache as the catalog's last, and the database relied on
/// it, and the next record was appended after it. Its pages lost read as
/// an interrupted write, and the catalog was cut back past both.
#[test]
fn a_checkpoint_after_a_failed_catalog_sync_outlives_a_power_loss() {
    for crash in [Crash::Zeros, Crash::Older] {
        let mut run = Run::new(Some(SEGMENT));
        run.insert(1, Again::Restarted);
        run.fs.fail_sync("catalog", 0);
        run.checkpoint(Again::Restarted);
        assert!(!run.fs.armed(), "the catalog's sync failed");
        run.insert(2, Again::Restarted);
        run.checkpoint(Again::Restarted);
        run.insert(3, Again::Restarted);
        assert_eq!(run.acknowledged, BTreeSet::from([1, 2, 3]));
        run.crash_and_check(crash, "catalog");
    }
}

/// The workload the sweep fails a sync in, each failure followed by the
/// opening again `again` says, then more commits and checkpoints.
fn workload(run: &mut Run, again: Again) {
    run.insert(1, again);
    run.checkpoint(again);
    run.insert(2, again);
    run.insert(3, again);
    run.checkpoint(again);
    run.insert(4, again);
    run.checkpoint(again);
    run.insert(5, again);
    run.insert(6, again);
}

/// Verifies: [DESIGN] RULES.md D25, D4320, R-TEST-5. Each sync the
/// workload makes of the database's files fails in turn, one per run, of
/// the log, the catalog, the side files and the data file. The database
/// is opened again in place or by a new handle over the same cache, and
/// commits and checkpoints go on. After a power loss, each lost page read
/// as zeros or as it was, the database opens and holds every commit it
/// acknowledged, and none it was not asked for.
/// Regression test (R-TEST-7). Before, a failed sync of the log or the
/// catalog lost commits acknowledged after it, as the tests above show.
#[test]
fn every_failed_sync_of_a_workload_loses_no_acknowledged_commit() {
    for again in [Again::InPlace, Again::Restarted] {
        let mut failed: Vec<PathBuf> = Vec::new();
        for skip in 0..MOST_SYNCS {
            let mut ran = Vec::new();
            for crash in [Crash::Zeros, Crash::Older] {
                let mut run = Run::new(Some(SEGMENT));
                run.fs.fail_sync(DIR, skip);
                workload(&mut run, again);
                ran.push(run.fs.failed());
                run.crash_and_check(crash, &format!("{again:?}, the sync after {skip}"));
            }
            if ran.iter().all(Vec::is_empty) {
                break;
            }
            failed.extend(ran.into_iter().flatten());
        }
        let named = |p: &PathBuf, kind: &str| if kind == "data" { p.ends_with(kind) } else { ForgetfulFileSystem::holds(p, kind) };
        for kind in ["/log/", "catalog", ".shadow", "data"] {
            assert!(failed.iter().any(|p| named(p, kind)), "{again:?}: no failed sync of {kind}: {failed:?}");
        }
    }
}
