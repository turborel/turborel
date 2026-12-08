//! \[DESIGN\] The thread manager (RULES.md D55). Every thread a database
//! runs, and its background work, is started, run and stopped here. Each
//! is labelled, with a state an operator sees (`Database::jobs`).
//!
//! Background work is a job. It is a function of the database, such as
//! its checkpoints, its maintenance, its log's syncs or its scans'
//! read-ahead, that a session asks for as it comes due, at once or after a
//! time. The database's JOBS.POLICY says how a job asked for is done.
//! Under AUTOMATIC it is done on a thread of its own, started the first
//! time and told as an event. Under MANUAL it is done only when the
//! program asks (`Database::run_due`). Under PAUSED it is not done until
//! the policy changes. A job's error is noted and told. A panic in it is
//! caught and told, and its thread goes on. Once its database is closing,
//! no job's thread starts, and each is stopped and joined. A close that
//! fails lets them start again.
//!
//! The turns jobs take (`Turn`) refuse the thread already holding them, so
//! a plug-in that calls back is refused rather than left waiting for
//! itself (RULES.md R-ERR-4).

mod clocks;
pub(crate) mod meter;
mod morsels;
mod parts;
mod pipes;
mod pool;
mod processors;
mod scoped;
mod share;
mod turn;
mod waits;
mod worker;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use clocks::{Clocked, Clocks};
pub(crate) use morsels::morsels;
pub(crate) use parts::{beside, part_thread};
pub(crate) use pipes::{pipe_reader, plugin_sender};
pub(crate) use pool::{Pool, Task};
pub use processors::online;
pub(crate) use processors::{Follower, Processors};
pub(crate) use scoped::on_threads;
pub(crate) use share::{Held as SharedWorkers, Share, below};
pub(crate) use turn::{Hold, Turn, Turned};
pub use waits::{LongWait, WaitKind, set_long_wait};
pub(crate) use waits::{wait_begins, wait_ends, waiting};
use worker::Worker;

use crate::db::{Database, WeakDatabase};
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError};
use crate::sync::lock_builtin;

/// \[DESIGN\] The stack of every thread Turborel makes, in bytes (RULES.md
/// D1472). Statements run on the server's blocking threads and the
/// executor's workers, and recursion over a statement's tree is bounded by
/// its limits (R-CF-6). It is the most stack the deepest statements those
/// limits allow were measured to need, on each platform, built as the
/// tests are, twice over (`turborel_test_support::stack`).
pub const STACK_BYTES: usize = 8 << 20;

/// A builder of the thread `name`, of a stack of `STACK_BYTES`. Every
/// thread Turborel makes begins from it, so none takes the system's or
/// the standard library's own size, which RUST_MIN_STACK would change
/// (RULES.md D1472).
pub fn builder(name: String) -> std::thread::Builder {
    std::thread::Builder::new().name(name).stack_size(STACK_BYTES)
}

/// \[DESIGN\] How a database's background work runs, as the setting
/// JOBS.POLICY says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobPolicy {
    /// On threads of its own, as it comes due.
    Automatic,
    /// Only when the program asks (`Database::run_due`).
    Manual,
    /// Not at all, and what comes due is kept until the policy changes.
    Paused,
}

/// The words JOBS.POLICY takes.
const AUTOMATIC: &str = "AUTOMATIC";
/// See `AUTOMATIC`.
const MANUAL: &str = "MANUAL";
/// See `AUTOMATIC`.
const PAUSED: &str = "PAUSED";

impl JobPolicy {
    /// The words JOBS.POLICY takes, in the order of the policies.
    pub const WORDS: [&'static str; 3] = [AUTOMATIC, MANUAL, PAUSED];

    /// The policy `word` names, AUTOMATIC for any other.
    pub(crate) fn of(word: &str) -> JobPolicy {
        if word.eq_ignore_ascii_case(MANUAL) {
            JobPolicy::Manual
        } else if word.eq_ignore_ascii_case(PAUSED) {
            JobPolicy::Paused
        } else {
            JobPolicy::Automatic
        }
    }

    /// The word JOBS.POLICY takes for it.
    pub fn word(self) -> &'static str {
        match self {
            JobPolicy::Automatic => AUTOMATIC,
            JobPolicy::Manual => MANUAL,
            JobPolicy::Paused => PAUSED,
        }
    }
}

/// \[DESIGN\] What a job is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    /// Nothing asked of it.
    Idle,
    /// Asked for, not yet done.
    Due,
    /// Being done.
    Running,
}

impl JobState {
    /// Its name, as INFORMATION_SCHEMA.JOBS shows it.
    pub fn word(self) -> &'static str {
        match self {
            JobState::Idle => "IDLE",
            JobState::Due => "DUE",
            JobState::Running => "RUNNING",
        }
    }
}

/// \[DESIGN\] What happened to a job's thread, as an event tells.
#[derive(Debug, Clone)]
pub enum ThreadChange {
    /// Its thread started.
    Started,
    /// Its thread was stopped and joined.
    Stopped,
    /// Its work failed, with this error. It is asked for again as it comes
    /// due.
    Failed(SqlError),
    /// Its work panicked, and its thread goes on.
    Restarted,
}

/// \[DESIGN\] A job, as the manager shows it.
#[derive(Debug, Clone)]
pub struct JobInfo {
    /// Its label, `turborel-<kind>`.
    pub label: &'static str,
    /// What it is doing.
    pub state: JobState,
    /// Whether a thread of its own runs it now.
    pub threaded: bool,
    /// The times its work was done.
    pub runs: u64,
    /// The times its work panicked.
    pub restarts: u64,
    /// The error of its last work, if it failed.
    pub last_error: Option<SqlError>,
}

/// \[DESIGN\] How a part of a database below it, which knows no database,
/// asks for one of its jobs. The buffer pool asks so for the read-ahead
/// job (`disk/buffer/ahead.rs`), and a plug-in's threads for its job
/// (`Database::job_asker`), as a transport does as frames arrive (RULES.md
/// D55). It holds the database weakly, so it never keeps it open, and it
/// asks for nothing once the database is gone.
///
/// \[DESIGN\] It holds the database inside a closure, seen as a trait
/// object. The database holds the buffer pool, which holds an asker, and
/// the compiler proves a type `Send` or `Sync` by walking each type its
/// fields hold. A field of the database's own type here would have each
/// proof about a database, a session or a plan walk the database again
/// from the buffer pool, a chain longer than the compiler's default
/// recursion limit, so that every program using the library would have
/// to raise it. The proof stops at the closure's `Send + Sync`.
#[derive(Clone)]
pub struct JobAsker(Arc<dyn Fn() + Send + Sync>);

impl JobAsker {
    /// What asks for job `job` of `db`.
    pub(crate) fn new(db: WeakDatabase, job: JobHandle) -> JobAsker {
        JobAsker(Arc::new(move || {
            if let Some(db) = db.upgrade() {
                db.request_job(job, Duration::ZERO);
            }
        }))
    }

    /// Asks for the job, which runs as JOBS.POLICY says.
    pub fn ask(&self) {
        (self.0)();
    }
}

/// The work of a job. Done for the database, it says when to do it again
/// unasked, which is at once for none left undone, after a time, or not.
/// It is the database's own, or a plug-in's (`BackgroundJob`).
#[derive(Clone)]
pub(crate) enum Work {
    /// The database's own, such as a checkpoint, maintenance, or a sync of
    /// its log.
    Own(fn(&Database) -> Result<Option<Duration>>),
    /// A plug-in's.
    Plugin(Arc<dyn BackgroundJob>),
}

impl Work {
    /// Does it, for `db`.
    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        match self {
            Work::Own(work) => work(db),
            Work::Plugin(job) => job.run(db),
        }
    }
}

/// \[DESIGN\] Background work a plug-in gives a database (RULES.md D55).
/// It is a job of the thread manager, run as JOBS.POLICY says, on a thread
/// labelled as it is, and shown among the database's jobs
/// (`Database::jobs`, INFORMATION_SCHEMA.JOBS), as a checkpoint is. Its
/// errors and panics are told as events, as the database's own jobs' are.
///
/// Its contract follows. `run` does its work for the database it is given,
/// the one it was added to, and says when to do it again unasked. That is
/// at once (zero), after a time, or not until asked
/// (`Database::request_job`). It holds no strong handle of the database
/// between runs, so the program's last handle dropped still stops and
/// joins it.
pub trait BackgroundJob: Send + Sync {
    /// Its label, `turborel-<kind>`, as its thread is named.
    fn label(&self) -> &'static str;
    /// Does its work once.
    ///
    /// # Errors
    ///
    /// Its work's, which is noted and told as an event.
    fn run(&self, db: &Database) -> Result<Option<Duration>>;
}

/// A job's place among its database's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JobId(usize);

/// \[DESIGN\] A plug-in's job added to a database (`Database::add_job`),
/// by which it is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobHandle(pub(crate) JobId);

/// A job. It holds its label, its work, how long after a failure its
/// thread tries again unasked, if at all, its thread, and what it did.
struct Job {
    label: &'static str,
    work: Work,
    retry: Option<Duration>,
    worker: Worker,
    record: Mutex<Record>,
}

/// What a job did, and whether it is asked for.
#[derive(Default)]
struct Record {
    due: bool,
    running: bool,
    runs: u64,
    restarts: u64,
    last_error: Option<SqlError>,
}

/// \[DESIGN\] A database's jobs. It holds those of its own, whether it is
/// closing, the executor's workers (`threads/pool.rs`, RULES.md D290), and
/// the members of its replica group its parallel parts may spread to
/// (`parts.rs`, RULES.md D1515), the ranges of its spanning database
/// (`span/link.rs`, RULES.md D3788), and the processors counted.
#[derive(Default)]
pub(crate) struct Jobs {
    listed: Mutex<Vec<Arc<Job>>>,
    closing: AtomicBool,
    workers: Arc<Pool>,
    spreading: crate::parts::Spreading,
    ranging: crate::span::link::Ranging,
    /// The processors the process may run on, which size the workers
    /// (`processors.rs`, RULES.md D2520).
    processors: Processors,
}

impl Jobs {
    /// The processors the process may run on, as last counted.
    pub(crate) fn processors(&self) -> &Processors {
        &self.processors
    }

    /// \[EXTENSION\] The spreader registered, if any (RULES.md D1515).
    pub(crate) fn spreading(&self) -> &crate::parts::Spreading {
        &self.spreading
    }

    /// \[EXTENSION\] The ranger registered, if any (RULES.md D3788).
    pub(crate) fn ranging(&self) -> &crate::span::link::Ranging {
        &self.ranging
    }

    /// The executor's workers, shared by every statement run in parallel.
    pub(crate) fn workers(&self) -> &Arc<Pool> {
        &self.workers
    }

    /// The job labelled `label`, doing `work`, tried again `retry` after a
    /// failure if given. It is added, or it is the one of that label already
    /// added.
    pub(crate) fn add(&self, label: &'static str, work: Work, retry: Option<Duration>) -> JobId {
        let mut jobs = lock_builtin(&self.listed);
        if let Some(at) = jobs.iter().position(|j| j.label == label) {
            return JobId(at);
        }
        let record = Mutex::new(Record::default());
        jobs.push(Arc::new(Job { label, work, retry, worker: Worker::default(), record }));
        JobId(jobs.len().saturating_sub(1))
    }

    /// Whether a job labelled `label` was added.
    pub(crate) fn has(&self, label: &str) -> bool {
        lock_builtin(&self.listed).iter().any(|j| j.label == label)
    }

    fn job(&self, id: JobId) -> Option<Arc<Job>> {
        lock_builtin(&self.listed).get(id.0).map(Arc::clone)
    }

    /// Whether job `id` has a thread of its own now.
    pub(crate) fn threaded_now(&self, id: JobId) -> bool {
        self.job(id).is_some_and(|job| job.worker.running())
    }

    fn all(&self) -> Vec<Arc<Job>> {
        lock_builtin(&self.listed).clone()
    }

    /// Asks for job `id` of `db`, which runs it as `policy` says.
    pub(crate) fn request(&self, id: JobId, db: &Database, policy: JobPolicy) {
        self.request_after(id, db, policy, Duration::ZERO);
    }

    /// Asks for job `id` of `db`, which runs it as `policy` says. Under
    /// AUTOMATIC its thread runs it `after` from now, or sooner if asked
    /// again. Under MANUAL the program runs it when it runs what is due.
    pub(crate) fn request_after(&self, id: JobId, db: &Database, policy: JobPolicy, after: Duration) {
        let Some(job) = self.job(id) else { return };
        lock_builtin(&job.record).due = true;
        if policy == JobPolicy::Automatic {
            self.threaded(&job, db, after);
        }
    }

    /// Wakes job `id` of `db`'s thread `after` from now, started if it has
    /// none, without asking for the job, so its work runs then under
    /// AUTOMATIC alone and shows as due meanwhile under none. Under MANUAL
    /// and PAUSED no thread runs, and it does nothing.
    pub(crate) fn wake_after(&self, id: JobId, db: &Database, policy: JobPolicy, after: Duration) {
        let Some(job) = self.job(id) else { return };
        if policy == JobPolicy::Automatic {
            self.threaded(&job, db, after);
        }
    }

    /// Wakes `job`'s thread, started if it has none, `after` from now,
    /// unless `db` is closing.
    fn threaded(&self, job: &Arc<Job>, db: &Database, after: Duration) {
        if self.closing.load(Ordering::Acquire) {
            return;
        }
        match job.worker.start(job.label, (db.downgrade(), Arc::clone(self.workers.clocks())), Arc::clone(job)) {
            Ok(true) => db.emit(&Event::Thread { label: job.label, change: ThreadChange::Started }),
            Ok(false) => {}
            Err(e) => db.emit(&Event::Thread { label: job.label, change: ThreadChange::Failed(e) }),
        }
        job.worker.request(after);
    }

    /// Does every job of `db` due, here, until none is.
    ///
    /// # Errors
    ///
    /// The first error of a job's work. The others are noted and told.
    pub(crate) fn run_due(&self, db: &Database) -> Result<()> {
        let mut failed = None;
        for job in self.all() {
            while lock_builtin(&job.record).due {
                if let Err(e) = job.run(db) {
                    failed = failed.or(Some(e));
                    break;
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Takes `policy` for `db`. If AUTOMATIC, each job due gets a thread.
    /// Else every thread is stopped and joined.
    pub(crate) fn apply(&self, db: &Database, policy: JobPolicy) {
        for job in self.all() {
            match policy {
                JobPolicy::Automatic => {
                    if lock_builtin(&job.record).due {
                        self.threaded(&job, db, Duration::ZERO);
                    }
                }
                JobPolicy::Manual | JobPolicy::Paused => job.stop(db),
            }
        }
    }

    /// Stops and joins every thread of `db`, which is closing. None starts
    /// again until `reopened`.
    pub(crate) fn closing(&self, db: &Database) {
        self.closing.store(true, Ordering::Release);
        self.all().iter().for_each(|job| job.stop(db));
    }

    /// Lets `db`'s jobs start again, as `policy` says, as its close failed.
    pub(crate) fn reopened(&self, db: &Database, policy: JobPolicy) {
        self.closing.store(false, Ordering::Release);
        self.apply(db, policy);
    }

    /// Each job, as the manager shows it.
    pub(crate) fn infos(&self) -> Vec<JobInfo> {
        self.all().iter().map(|job| job.info()).collect()
    }
}

impl Job {
    /// Does the work once, for `db`, and returns when to do it again
    /// unasked. Its error, or a panic in it, is kept and told.
    ///
    /// # Errors
    ///
    /// The work's error, and SQLCODE -910 if it panicked.
    fn run(&self, db: &Database) -> Result<Option<Duration>> {
        {
            let mut record = lock_builtin(&self.record);
            record.due = false;
            record.running = true;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.work.run(db)));
        let panicked = outcome.is_err();
        let done = outcome.unwrap_or_else(|_| {
            Err(SqlError::new(Code::Api, format!("[DESIGN] the work of {} panicked, and is asked for again as it comes due", self.label)))
        });
        {
            let mut record = lock_builtin(&self.record);
            record.running = false;
            record.runs = record.runs.saturating_add(1);
            record.restarts = record.restarts.saturating_add(u64::from(panicked));
            record.last_error = done.as_ref().err().cloned();
            record.due |= done.as_ref().is_ok_and(|again| again.is_some_and(|a| a.is_zero()));
        }
        // Told with no lock held, as the sink is a plug-in (RULES.md
        // R-ERR-4).
        if panicked {
            db.emit(&Event::Thread { label: self.label, change: ThreadChange::Restarted });
        }
        if let Err(e) = &done {
            db.emit(&Event::Thread { label: self.label, change: ThreadChange::Failed(e.clone()) });
        }
        done
    }

    /// When its thread does its work again unasked after `done`. It is at
    /// once while it is due, else as the work said, or its retry after a
    /// failure.
    fn next(&self, done: &Result<Option<Duration>>) -> Option<Duration> {
        if lock_builtin(&self.record).due {
            return Some(Duration::ZERO);
        }
        match done {
            Ok(again) => *again,
            Err(_) => self.retry,
        }
    }

    /// Stops and joins its thread, if it has one, telling `db`.
    fn stop(&self, db: &Database) {
        if self.worker.stop() {
            db.emit(&Event::Thread { label: self.label, change: ThreadChange::Stopped });
        }
    }

    fn info(&self) -> JobInfo {
        let record = lock_builtin(&self.record);
        let state = if record.running {
            JobState::Running
        } else if record.due {
            JobState::Due
        } else {
            JobState::Idle
        };
        JobInfo {
            label: self.label,
            state,
            threaded: self.worker.running(),
            runs: record.runs,
            restarts: record.restarts,
            last_error: record.last_error.clone(),
        }
    }
}

// Unit tests of the policy's words (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D55. Each policy has its word, read back
    /// whatever its case; a word of none is AUTOMATIC.
    #[test]
    fn policies_have_their_words() {
        for policy in [JobPolicy::Automatic, JobPolicy::Manual, JobPolicy::Paused] {
            assert_eq!(JobPolicy::of(policy.word()), policy);
            assert_eq!(JobPolicy::of(&policy.word().to_ascii_lowercase()), policy);
            assert!(JobPolicy::WORDS.contains(&policy.word()));
        }
        assert_eq!(JobPolicy::of("SOMETIMES"), JobPolicy::Automatic);
    }

    /// Verifies: [DESIGN] RULES.md D55. A part of a database below it asks
    /// for a job through its asker, the job due then as the policy says;
    /// once the database is gone, it asks for nothing.
    #[test]
    fn an_asker_asks_while_its_database_is() {
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        let label = "turborel-read-ahead";
        let job = db.snapshot().unwrap().jobs.add(label, Work::Own(|_| Ok(None)), None);
        let asker = JobAsker::new(db.downgrade(), JobHandle(job));
        let state = |of: &Database| of.jobs().into_iter().find(|j| j.label == label).map(|j| j.state);
        assert_eq!(state(&db), Some(JobState::Idle));
        asker.ask();
        assert_eq!(state(&db), Some(JobState::Due));
        drop(db);
        asker.ask();
    }
}
