//! \[EXTENSION\] The driver as jobs of the thread manager (RULES.md D55,
//! D57, D1425), added to the replica's database together (`DriverJob::add`).
//! One moves its inputs on, run again a tick later and asked for by a
//! transport as frames arrive (`Database::request_job`). The other carries
//! out what the database is asked, as the first asks for it. Labelled
//! `turborel-replica` and `turborel-replica-apply`, they are shown among
//! the database's jobs, INFORMATION_SCHEMA.JOBS among them.
//!
//! \[DESIGN\] Apart, the consensus never waits for its database. While the
//! database replays, is promoted, or is deposed and opened again, which
//! can take longer than a view timeout, the replica still hears its
//! primary, answers its PREPAREs and, as primary, sends its heartbeats, so
//! the database's work alone starts no view change.

use std::sync::Arc;
use std::time::Duration;

use turborel::db::Database;
use turborel::error::Result;
use turborel::threads::{BackgroundJob, JobHandle};

use super::Driver;

/// \[EXTENSION\] The label of a replica's driver job and thread.
pub const JOB_LABEL: &str = "turborel-replica";

/// \[EXTENSION\] The label of the job and thread carrying out what a
/// replica's database is asked.
pub const APPLY_LABEL: &str = "turborel-replica-apply";

/// \[EXTENSION\] A replica's driver as its database's job, moving its
/// inputs on.
pub struct DriverJob {
    driver: Arc<Driver>,
    every: Duration,
    /// The job carrying out what the database is asked.
    apply: JobHandle,
}

/// The job carrying out what a replica's database is asked.
struct ApplyJob(Arc<Driver>);

impl DriverJob {
    /// Adds `driver`'s jobs to `db`, its database, and gives the handle of
    /// the one moving its inputs on, which a transport asks for as frames
    /// arrive. That one runs again `every` after each turn, its consensus's
    /// tick, and asks for the other as the database is asked anything.
    ///
    /// # Errors
    ///
    /// `Database::add_job`'s.
    pub fn add(db: &Database, driver: &Arc<Driver>, every: Duration) -> Result<JobHandle> {
        let apply = db.add_job(Arc::new(ApplyJob(Arc::clone(driver))))?;
        db.add_job(Arc::new(DriverJob { driver: Arc::clone(driver), every, apply }))
    }
}

impl BackgroundJob for DriverJob {
    fn label(&self) -> &'static str {
        JOB_LABEL
    }

    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        self.driver.move_on()?;
        if self.driver.owes() {
            db.request_job(self.apply, Duration::ZERO);
        }
        Ok(Some(self.every))
    }
}

impl BackgroundJob for ApplyJob {
    fn label(&self) -> &'static str {
        APPLY_LABEL
    }

    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        self.0.carry_out(db)?;
        Ok(None)
    }
}
