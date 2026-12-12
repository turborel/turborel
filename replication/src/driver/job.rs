//! \[EXTENSION\] The driver as jobs of the thread manager (RULES.md D55,
//! D57, D1425, D1635), added to the replica's database together
//! (`DriverJob::add`). One moves its inputs on, run again a tick later and
//! asked for by a transport as frames arrive (`Database::request_job`).
//! Another carries out what the database is asked, as the first asks for
//! it. The third makes the journal durable, as the first asks for it after
//! each turn. Labelled `turborel-replica`, `turborel-replica-apply` and
//! `turborel-replica-sync`, they are shown among the database's jobs,
//! INFORMATION_SCHEMA.JOBS among them.
//!
//! \[DESIGN\] Apart, the consensus never waits for its database. While the
//! database replays, is promoted, or is deposed and opened again, which
//! can take longer than a view timeout, the replica still hears its
//! primary, answers its PREPAREs and, as primary, sends its heartbeats, so
//! the database's work alone starts no view change. \[DESIGN\] So too
//! while the journal's sync waits on a slow disk (RULES.md D1635).
//!
//! \[DESIGN\] One given what makes its driver again (`DriverJob::restarting`)
//! starts a driver failed of I/O again in place (RULES.md D1429), first at
//! once and then after twice as long each time, up to `MOST_WAITS` of its
//! interval, until it moves on again. \[DESIGN\] One failed of a limit on
//! resources, as STORAGE.MAX_BYTES refuses a spill file its database's
//! replay or opening again writes, is started again so too (RULES.md
//! D3640). While it waits the job looks at its database's limit each
//! interval, and tries at once, its waits begun again, as the limit is
//! raised, so a member resumes as soon as an operator gives it room.
//! \[DESIGN\] The same look serves a state transfer its limit refused
//! room: a limit raised has a fetch waiting for room ask again at once
//! (`Driver::room_given`, RULES.md D3660). A driver failed still looks at
//! its room each interval and tells it the group, before it tries to start
//! again, so the primary judges it by its limit as it now stands (RULES.md
//! D3662). Every one halts a primary whose
//! database stopped taking changes, to be started again so where it can
//! be, or its node stopped (RULES.md D1618).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel::db::{Database, Standby};
use turborel::error::Result;
use turborel::files::UNBOUNDED;
use turborel::threads::{BackgroundJob, JobHandle};

use super::restart::restarts;
use super::{Driver, Remake};

/// \[DESIGN\] The most intervals a job waits between tries to start its
/// driver again, a view timeout's ticks (RULES.md D1429, D3923). The
/// waits double, as truncated binary exponential backoff does [Metcalfe
/// and Boggs 1976], so the cap bounds how long a replica stays out once
/// its disk has room again. A view timeout is what its group already
/// waits on a member gone silent, so a replica back within one costs its
/// group no more than a member's silence does. A try reopens the journal,
/// a few file operations, so trying once a view timeout while the disk
/// stays full costs little.
const MOST_WAITS: u64 = crate::vr::VIEW_TIMEOUT_TICKS;

/// \[EXTENSION\] The label of a replica's driver job and thread.
pub const JOB_LABEL: &str = "turborel-replica";

/// \[EXTENSION\] The label of the job and thread carrying out what a
/// replica's database is asked.
pub const APPLY_LABEL: &str = "turborel-replica-apply";

/// \[DESIGN\] The label of the job and thread making a replica's journal
/// durable (RULES.md D1635).
pub const SYNC_LABEL: &str = "turborel-replica-sync";

/// \[EXTENSION\] A replica's driver as its database's job, moving its
/// inputs on.
pub struct DriverJob {
    driver: Arc<Driver>,
    every: Duration,
    /// The job carrying out what the database is asked.
    apply: JobHandle,
    /// \[DESIGN\] The job making the journal durable (RULES.md D1635).
    sync: JobHandle,
    /// What starts the driver again, failed of I/O or of a limit on
    /// resources, if anything does.
    remake: Option<Remake>,
    /// When it may try that next, how long it waits after, and the limit
    /// its database had as it last looked (`limit_of`).
    next: Mutex<Tries>,
    /// \[EXTENSION\] The standby it serves in place of the database it is
    /// a job of, a log service member's relay (RULES.md D3101), if any.
    standby: Option<Arc<dyn Standby>>,
}

/// When a job may next try to start its driver again, how long it waits
/// after that, and its database's limit as it last looked (`limit_of`).
struct Tries {
    /// When it may try next.
    at: Instant,
    /// How long it waits after that try.
    wait: Duration,
    /// The limit as it last looked.
    limit: u64,
}

/// The job carrying out what a replica's database is asked, or the
/// standby given in its place.
struct ApplyJob(Arc<Driver>, Option<Arc<dyn Standby>>);

/// \[DESIGN\] The job making a replica's journal durable (RULES.md D1635),
/// and the one carrying out what the database is asked, which it asks for
/// as a sync lets records be given the database (RULES.md D4141).
struct SyncJob(Arc<Driver>, JobHandle);

impl DriverJob {
    /// Adds `driver`'s jobs to `db`, its database, and gives the handle of
    /// the one moving its inputs on, which a transport asks for as frames
    /// arrive. That one runs again `every` after each turn, its consensus's
    /// tick, asks for the job making the journal durable after each turn,
    /// and for the one carrying out what the database is asked as it is
    /// asked anything.
    ///
    /// # Errors
    ///
    /// `Database::add_job`'s.
    pub fn add(db: &Database, driver: &Arc<Driver>, every: Duration) -> Result<JobHandle> {
        DriverJob::added(db, driver, (every, None), None)
    }

    /// \[DESIGN\] As `add`, the driver started again by `remake` once it
    /// fails of I/O (RULES.md D1429).
    ///
    /// # Errors
    ///
    /// `Database::add_job`'s.
    pub fn restarting(db: &Database, driver: &Arc<Driver>, every: Duration, remake: Remake) -> Result<JobHandle> {
        DriverJob::added(db, driver, (every, None), Some(remake))
    }

    /// \[EXTENSION\] As `add`, the driver serving `standby`, a log service
    /// member's relay, in place of `db`, the node's database whose jobs
    /// they are (RULES.md D3101). A stop of `db`'s log halts it not.
    ///
    /// # Errors
    ///
    /// `Database::add_job`'s.
    pub fn add_over(db: &Database, driver: &Arc<Driver>, every: Duration, standby: Arc<dyn Standby>) -> Result<JobHandle> {
        DriverJob::added(db, driver, (every, Some(standby)), None)
    }

    /// \[DESIGN\] As `add_over`, the driver started again by `remake` once
    /// it fails of I/O or of a limit on resources, as a log service
    /// member's is (RULES.md D1429, D3642). Its relay has no limit of its
    /// own to look at, so it tries again as its waits end.
    ///
    /// # Errors
    ///
    /// `Database::add_job`'s.
    pub fn restarting_over(
        db: &Database,
        driver: &Arc<Driver>,
        (every, standby): (Duration, Arc<dyn Standby>),
        remake: Remake,
    ) -> Result<JobHandle> {
        DriverJob::added(db, driver, (every, Some(standby)), Some(remake))
    }

    /// The jobs of `add`, over `standby` if given, starting the driver
    /// again by `remake` if given.
    fn added(
        db: &Database,
        driver: &Arc<Driver>,
        (every, standby): (Duration, Option<Arc<dyn Standby>>),
        remake: Option<Remake>,
    ) -> Result<JobHandle> {
        let apply = db.add_job(Arc::new(ApplyJob(Arc::clone(driver), standby.clone())))?;
        let sync = db.add_job(Arc::new(SyncJob(Arc::clone(driver), apply)))?;
        let next = Mutex::new(Tries { at: Instant::now(), wait: every, limit: limit_of(db) });
        db.add_job(Arc::new(DriverJob { driver: Arc::clone(driver), every, apply, sync, remake, next, standby }))
    }

    /// \[DESIGN\] Whether `db`'s limit was raised or lifted since the job
    /// last looked, as it looks each run (RULES.md D3640, D3660).
    fn limit_raised(&self, db: &Database) -> bool {
        let limit = limit_of(db);
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let raised = limit > next.limit;
        next.limit = limit;
        raised
    }

    /// The driver started again if it failed and it is time to try. Else it
    /// gives how long until it next looks, and none if the driver did not
    /// fail. A try that fails, or one that starts it, waits twice as long
    /// before the next. The wait goes back to one interval once the driver
    /// has run `MOST_WAITS` intervals unfailed. \[DESIGN\] While it waits
    /// it looks at its database's limit each interval, and a limit
    /// `raised` since it last looked has it try at once, its waits begun
    /// again from one interval (RULES.md D3640).
    fn started_again(&self, raised: bool, remake: &Remake) -> Result<Option<Duration>> {
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let limit = next.limit;
        let now = Instant::now();
        let most = most_wait(self.every);
        if self.driver.failed().is_none() {
            if next.at.checked_add(most).is_some_and(|calm| now > calm) {
                *next = Tries { at: now, wait: self.every, limit };
            }
            return Ok(None);
        }
        let left = next.at.saturating_duration_since(now);
        if !due(left, raised) {
            return Ok(Some(left.min(self.every)));
        }
        let wait = if raised { self.every } else { next.wait };
        *next = Tries { at: now.checked_add(wait).unwrap_or(now), wait: wait.saturating_mul(2).min(most), limit };
        drop(next);
        // [DESIGN] RULES.md D1429, D4320. A try whose making again fails of
        // I/O or of a limit, as an opening that writes again what its log
        // holds fails on a full disk, waits for the next, which the job
        // would not ask for once its run failed.
        match self.driver.start_again(remake) {
            Ok(started) => Ok(if started { None } else { Some(self.every) }),
            Err(e) => {
                if restarts(&e) {
                    return Ok(Some(self.every));
                }
                Err(e)
            }
        }
    }
}

/// \[DESIGN\] The longest a job of interval `every` waits between tries
/// to start its driver again, `MOST_WAITS` intervals, a view timeout when
/// the interval is the replica's tick (RULES.md D3923).
fn most_wait(every: Duration) -> Duration {
    every.saturating_mul(u32::try_from(MOST_WAITS).unwrap_or(u32::MAX))
}

/// \[DESIGN\] Whether a try to start a driver again is due, its wait
/// having no time `left`, or its database's limit `raised` since the job
/// last looked (RULES.md D1429, D3640).
fn due(left: Duration, raised: bool) -> bool {
    left.is_zero() || raised
}

/// \[DESIGN\] The STORAGE.MAX_BYTES of `db`, `UNBOUNDED` for none or for a
/// database whose files it does not bound, so a limit lifted counts as
/// one raised (RULES.md D3640).
fn limit_of(db: &Database) -> u64 {
    Standby::space(db).map_or(UNBOUNDED, |space| if space.max == 0 { UNBOUNDED } else { space.max })
}

impl BackgroundJob for DriverJob {
    fn label(&self) -> &'static str {
        JOB_LABEL
    }

    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        // [DESIGN] RULES.md D1618. A primary whose database stopped taking
        // changes is halted, to be started again, or its node stopped, so
        // its group elects another writer. A relay has no log of its own.
        if self.standby.is_none() {
            self.driver.halt_stopped(db.log_failure());
        }
        // [DESIGN] RULES.md D3662. Looked at and told, failed or not.
        match &self.standby {
            Some(standby) => self.driver.share_room(&**standby),
            None => self.driver.share_room(db),
        }
        let raised = self.limit_raised(db);
        if let Some(remake) = &self.remake
            && let Some(wait) = self.started_again(raised, remake)?
        {
            return Ok(Some(wait));
        }
        // [DESIGN] RULES.md D3660. A fetch waiting for room asks again.
        if raised && self.driver.failed().is_none() {
            self.driver.room_given()?;
        }
        // \[DESIGN\] Its journal made durable on a job of its own, so a slow
        // disk holds no tick nor heartbeat (RULES.md D1635).
        let moved = self.driver.move_inputs();
        if moved.is_ok() {
            db.request_job(self.sync, Duration::ZERO);
        }
        // Asked though the inputs failed, if it starts the driver again,
        // which has its database opened again whatever fails after
        // (RULES.md D1429).
        if self.driver.owes() && (moved.is_ok() || self.remake.is_some()) {
            db.request_job(self.apply, Duration::ZERO);
        }
        moved?;
        Ok(Some(self.every))
    }
}

impl BackgroundJob for ApplyJob {
    fn label(&self) -> &'static str {
        APPLY_LABEL
    }

    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        match &self.1 {
            Some(standby) => self.0.carry_out(&**standby)?,
            None => self.0.carry_out(db)?,
        }
        Ok(None)
    }
}

impl BackgroundJob for SyncJob {
    fn label(&self) -> &'static str {
        SYNC_LABEL
    }

    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        self.0.move_durable()?;
        // [DESIGN] RULES.md D4141. The records its sync made deliverable
        // are given at once, not a tick later.
        if self.0.owes() {
            db.request_job(self.1, Duration::ZERO);
        }
        Ok(None)
    }
}

// Unit tests of when a try to start a driver again is due (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests;
