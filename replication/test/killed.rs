//! A replica killed as primary, its database's files and its journal kept
//! as a process kill leaves them, opened again holds every record its group
//! committed, a user among them, before it serves (RULES.md D1413, D4144).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::{Log, MemoryLog};
use turborel::threads::{JobHandle, JobPolicy};
use turborel_replication::driver::{Ticks, Unwatched};
use turborel_replication::{Driver, DriverJob, GroupLogs, LogJournal, Parts, Recovered, ReplicaId, Vr, WholeFiles};
use turborel_test_support::database::rows;
use turborel_test_support::replication::configuration;

use crate::common::options;
use crate::restart::{Alone, Stepping, run_until};

/// A replica alone, its journal over `log` and its database's files on
/// `fs`, made again from what the journal recovered if it was, run as its
/// jobs.
fn alone_on(fs: &Arc<dyn FileSystem>, log: &Arc<dyn Log>) -> (Arc<Driver>, Database, JobHandle) {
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
        wait: Arc::new(Stepping),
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
        let (driver, db, job) = alone_on(&fs, &log);
        assert!(run_until(&db, job, &|| driver.serving().is_some()), "it serves");
        let steps: [&dyn Fn(&Database); 4] = [
            &|db| db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap(),
            &|db| {
                let s = db.session("APP");
                s.run("INSERT INTO T VALUES (1)").unwrap();
                s.commit().unwrap();
            },
            &|db| db.create_user("U1385", b"secret").unwrap(),
            &|db| {
                let s = db.session("APP");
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
    let (driver, db, job) = alone_on(&fs, &log);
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
