//! A replica killed as primary, its database's files and its journal kept
//! as a process kill leaves them, opened again holds every record its group
//! committed, a user among them, before it serves (RULES.md D1413, D4144, D4147).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Result;
use turborel::log::{Log, MemoryLog};
use turborel::threads::{JobHandle, JobPolicy};
use turborel_replication::driver::{Ticks, Unwatched, Wait};
use turborel_replication::{Driver, DriverJob, GroupLogs, LogJournal, Parts, Recovered, ReplicaId, Vr, WholeFiles};
use turborel_test_support::database::rows;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::configuration;
use turborel_test_support::replication::sim::Replicas;

use crate::common::{make_vr, options};
use crate::databases::calm_plan;
use crate::restart::{Alone, Stepping, run_until};

/// A replica alone, its journal over `log` and its database's files on
/// `fs`, made again from what the journal recovered if it was, run as its
/// jobs.
fn alone_on(fs: &Arc<dyn FileSystem>, log: &Arc<dyn Log>, wait: Arc<dyn Wait>) -> (Arc<Driver>, Database, JobHandle) {
    let (journal, recovered) = LogJournal::open(Arc::clone(log)).unwrap();
    let members = configuration(&[ReplicaId(1_u32)]);
    let made = recovered != Recovered::default();
    let vr = if made {
        Vr::restart(&members, ReplicaId(1_u32), options(), recovered.clone(), 7_u64).unwrap()
    } else {
        Vr::new(&members, ReplicaId(1_u32), options()).unwrap()
    };
    let tick = Duration::from_millis(1_u64);
    let driver = Driver::new(Parts {
        consensus: Box::new(vr),
        journal: Box::new(journal),
        first: recovered.first,
        records: recovered.records,
        delivered: recovered.delivered,
        retain_bytes: u64::MAX,
        transport: Arc::new(Alone),
        inbox: Arc::default(),
        ticker: Arc::new(Ticks::every(tick)),
        wait,
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), std::path::PathBuf::from("/transfer"))),
    });
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let job = DriverJob::add(&db, &driver, tick).unwrap();
    (driver, db, job)
}

/// A primary alone that made a table, a row, a user and a second row,
/// `checkpoint` taking a checkpoint after the step it names, killed and
/// opened again. It serves both rows and the user once it serves again.
fn killed_after(checkpoint: Option<usize>) {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    {
        let (driver, db, job) = alone_on(&fs, &log, Arc::new(Stepping));
        assert!(run_until(&db, job, &|| driver.serving().is_some()), "it serves");
        let steps: [&dyn Fn(&Database); 4] = [
            &|of| {
                of.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
            },
            &|of| {
                let s = of.session("APP");
                s.run("INSERT INTO T VALUES (1)").unwrap();
                s.commit().unwrap();
            },
            &|of| of.create_user("U1385", b"secret").unwrap(),
            &|of| {
                let s = of.session("APP");
                s.run("INSERT INTO T VALUES (2)").unwrap();
                s.commit().unwrap();
            },
        ];
        for (n, step) in steps.iter().enumerate() {
            step(&db);
            if checkpoint == Some(n) {
                db.checkpoint().unwrap();
            }
        }
        assert!(db.is_user("U1385").unwrap());
        // Left without a close, as a kill leaves it.
        drop((db, driver));
    }
    let (driver, db, job) = alone_on(&fs, &log, Arc::new(Stepping));
    assert!(run_until(&db, job, &|| driver.serving().is_some() && !driver.rejoining()), "it serves again");
    assert!(db.is_user("U1385").unwrap(), "the user its group committed, checkpoint after {checkpoint:?}");
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
}

/// Verifies: [DESIGN] RULES.md D1413, D4144. A primary killed with no
/// checkpoint taken holds what it committed once it serves again.
#[test]
fn a_primary_killed_before_any_checkpoint_holds_what_it_committed() {
    killed_after(None);
}

/// Verifies: [DESIGN] RULES.md D1413, D4144. A primary killed after a
/// checkpoint taken before the user was made, or after it, holds the user
/// once it serves again.
#[test]
fn a_primary_killed_after_a_checkpoint_holds_the_user_it_made() {
    for at in 0..4 {
        killed_after(Some(at));
    }
}

/// A sync's wait that moves the driver's inputs on itself, but holds the
/// first wait once armed until let go, as a group slow to answer holds a
/// primary's sync.
#[derive(Default)]
struct Held {
    armed: AtomicBool,
    holding: AtomicBool,
    go: Mutex<bool>,
}

impl Wait for Held {
    fn wait(&self, driver: &Arc<Driver>) -> Result<()> {
        if self.armed.swap(false, Ordering::SeqCst) {
            self.holding.store(true, Ordering::SeqCst);
            while !*self.go.lock().unwrap_or_else(PoisonError::into_inner) {
                thread::sleep(Duration::from_millis(1_u64));
            }
        }
        driver.step_inputs()
    }
}

/// Verifies: [DESIGN] RULES.md D4147, D1413, D25. A primary makes a user
/// while its sync waits for its group, and a checkpoint is asked
/// meanwhile. The checkpoint waits for the user's change to be published,
/// so its image holds the user. The primary is then killed before another
/// checkpoint, and opened again it serves the user. Regression test
/// (R-TEST-7). The checkpoint recorded an image past the user's record
/// whose catalog lacked the user, so the primary killed opened again
/// without the user its group had committed, and served without it as
/// backup and as primary again.
#[test]
fn a_checkpoint_while_a_user_is_made_never_loses_it_to_a_kill() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let log: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let held = Arc::new(Held::default());
    {
        let (driver, db, job) = alone_on(&fs, &log, Arc::<Held>::clone(&held));
        assert!(run_until(&db, job, &|| driver.serving().is_some()), "it serves");
        db.create_user("U1", b"secret").unwrap();
        held.armed.store(true, Ordering::SeqCst);
        thread::scope(|scope| {
            let making = scope.spawn(|| db.create_user("U1385", b"secret"));
            while !held.holding.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(1_u64));
            }
            let checkpoint = scope.spawn(|| db.checkpoint());
            thread::sleep(Duration::from_millis(50_u64));
            *held.go.lock().unwrap() = true;
            making.join().unwrap().unwrap();
            checkpoint.join().unwrap().unwrap();
        });
        assert!(db.is_user("U1385").unwrap());
        // Left without a close, as a kill leaves it.
        drop((db, driver));
    }
    let (driver, db, job) = alone_on(&fs, &log, Arc::new(Stepping));
    assert!(run_until(&db, job, &|| driver.serving().is_some() && !driver.rejoining()), "it serves again");
    assert!(db.is_user("U1").unwrap());
    assert!(db.is_user("U1385").unwrap(), "the user its group committed, made as a checkpoint was taken");
}

/// What replica `index`'s database serves, read as `user`, while it is up.
fn served(group: &Replicas, index: usize, user: &str) -> (bool, Vec<String>) {
    let db = group.database(index).unwrap();
    (db.is_user("U1385").unwrap(), rows(&db.session(user), "SELECT K FROM APP.T ORDER BY K").unwrap())
}

/// Verifies: [DESIGN] RULES.md D4147, D4144, D1413 [VRR §4.3]. A primary of
/// a group of three makes a table and a row, takes a checkpoint, then makes
/// a user, grants it the table and writes a row, which its group commits.
/// It is killed before another checkpoint, its unsynced writes lost. It
/// serves the user, its grant and both rows once it rejoins as a backup,
/// and again once it is primary again. Regression test (R-TEST-7). A
/// primary killed so opened again with less than its group had committed,
/// and never regained a user it had made.
#[test]
fn a_primary_killed_holds_what_its_group_committed_as_backup_and_as_primary_again() {
    let make: Make = Arc::new(make_vr);
    let mut group = Replicas::new(1, &calm_plan(), &make).unwrap();
    group.moments(50).unwrap();
    assert_eq!(group.primary(), Some(0));
    let first = group.database(0).unwrap();
    first.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V INTEGER)").unwrap();
    let s = first.session("APP");
    s.run("INSERT INTO T VALUES (1, 10)").unwrap();
    s.commit().unwrap();
    first.checkpoint().unwrap();
    first.create_user("U1385", b"secret").unwrap();
    s.run("GRANT SELECT ON T TO U1385").unwrap();
    s.run("INSERT INTO T VALUES (2, 20)").unwrap();
    s.commit().unwrap();
    group.moments(50).unwrap();
    let held = (true, vec!["1".to_owned(), "2".to_owned()]);
    assert_eq!(served(&group, 1, "U1385"), held, "a backup holds what the group committed");

    group.crash(0).unwrap();
    drop((s, first));
    group.moments(300).unwrap();
    assert_ne!(group.primary(), Some(0), "a backup serves the next view");
    assert_eq!(served(&group, 0, "U1385"), held, "the primary killed, a backup now");

    // The primaries after are killed in turn until it is primary again.
    for _ in 0_u32..6 {
        if group.primary() == Some(0) {
            break;
        }
        let primary = group.primary().unwrap();
        group.crash(primary).unwrap();
        group.moments(300).unwrap();
    }
    assert_eq!(group.primary(), Some(0), "it is primary again");
    assert_eq!(served(&group, 0, "U1385"), held, "the primary killed, primary again");
}
