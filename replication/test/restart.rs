//! A replica whose journal failed, started again in place from its files
//! (RULES.md D1429).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, Lsn};
use turborel::threads::JobPolicy;
use turborel_replication::driver::{Remake, Ticks, Unwatched, Wait};
use turborel_replication::{Consensus, Driver, DriverJob, GroupLogs, Journal, LogJournal, Parts, ReplicaId, Transport, Vr, WholeFiles};
use turborel_test_support::database::rows;
use turborel_test_support::logs::Watched;
use turborel_test_support::replication::configuration;

use crate::common::options;

/// A transport of a group of one. It sends nothing.
struct Alone;

impl Transport for Alone {
    fn send(&self, to: ReplicaId, _frame: &[u8]) -> Result<()> {
        Err(SqlError::new(Code::Api, format!("[TOOL] replica {} is no member", to.0)))
    }
    fn members(&self) -> Vec<ReplicaId> {
        vec![ReplicaId(1_u32)]
    }
}

/// A sync's wait that moves the driver's inputs on itself.
struct Stepping;

impl Wait for Stepping {
    fn wait(&self, driver: &Arc<Driver>) -> Result<()> {
        driver.step_inputs()
    }
}

/// What makes a replica alone again from `log`, as its node would start.
fn remaking(log: &Arc<Watched>) -> Remake {
    let log = Arc::clone(log);
    Arc::new(move || {
        let kept: Arc<dyn Log> = log.clone();
        let (opened, recovered) = LogJournal::open(kept)?;
        let vr = Vr::restart(&configuration(&[ReplicaId(1_u32)]), ReplicaId(1_u32), options(), recovered.clone(), 7_u64)?;
        let journal: Box<dyn Journal> = Box::new(opened);
        let vr: Box<dyn Consensus> = Box::new(vr);
        Ok((vr, journal, recovered))
    })
}

/// A replica alone, its journal over `log`, its database following it,
/// run as its jobs, started again by `remaking`.
fn alone(log: &Arc<Watched>) -> (Arc<Driver>, Database, turborel::threads::JobHandle) {
    let vr = Vr::new(&configuration(&[ReplicaId(1_u32)]), ReplicaId(1_u32), options()).unwrap();
    let kept: Arc<dyn Log> = log.clone();
    let (journal, _) = LogJournal::open(kept).unwrap();
    let tick = Duration::from_millis(1_u64);
    let driver = Driver::new(Parts {
        consensus: Box::new(vr),
        journal: Box::new(journal),
        first: Lsn(0_u64),
        records: Vec::new(),
        delivered: Lsn(0_u64),
        retain_bytes: u64::MAX,
        transport: Arc::new(Alone),
        inbox: Arc::default(),
        ticker: Arc::new(Ticks::every(tick)),
        wait: Arc::new(Stepping),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), std::path::PathBuf::from("/transfer"))),
    });
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let job = DriverJob::restarting(&db, &driver, tick, remaking(log)).unwrap();
    (driver, db, job)
}

/// Runs `db`'s jobs, `job` asked for, until `done` or 2000 tries pass, a
/// millisecond apart.
fn run_until(db: &Database, job: turborel::threads::JobHandle, done: &dyn Fn() -> bool) -> bool {
    for _ in 0_u32..2000_u32 {
        if done() {
            return true;
        }
        db.request_job(job, Duration::ZERO);
        // A try that fails is told as the job's failure, and tried again.
        let _tried = db.run_due();
        thread::sleep(Duration::from_millis(1_u64));
    }
    done()
}

/// Verifies: [DESIGN] RULES.md D25, D57, D1429. A replica whose journal
/// could not be written is started again in place from its files by its
/// job. Its journal is opened again, its consensus made from what that
/// holds, and its database opened again holding what was committed. It
/// serves again, the commit that failed not kept, and takes commits again.
/// Regression test (R-TEST-7). A replica whose journal could not be
/// written, as a full disk refuses, was halted for good. Its job failed
/// each turn after the disk had room again, until its node was started
/// again.
#[test]
fn a_replica_whose_journal_failed_serves_again_once_it_writes() {
    let log = Arc::new(Watched::default());
    let (driver, db, job) = alone(&log);
    assert!(run_until(&db, job, &|| driver.serving().is_some()), "it serves");
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();

    log.fail_appends.store(true, Ordering::SeqCst);
    let failed = s.run("INSERT INTO T VALUES (2)").and_then(|_| s.commit());
    assert!(failed.is_err(), "the commit its journal could not write fails");
    assert_eq!(driver.failed().map(|e| e.code), Some(Code::Io));
    drop(s);
    // Tried again while its journal still fails, it is not started for good.
    for _ in 0_u32..20_u32 {
        db.request_job(job, Duration::ZERO);
        let _tried = db.run_due();
    }

    log.fail_appends.store(false, Ordering::SeqCst);
    assert!(run_until(&db, job, &|| driver.serving().is_some() && driver.failed().is_none()), "started again, it serves");
    let again = db.session("APP");
    assert_eq!(rows(&again, "SELECT K FROM T ORDER BY K").unwrap(), ["1"]);
    again.run("INSERT INTO T VALUES (3)").unwrap();
    again.commit().unwrap();
    assert_eq!(rows(&again, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "3"]);
}
