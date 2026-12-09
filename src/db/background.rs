//! \[DESIGN\] A database's background work (RULES.md D55). The thread
//! manager (`threads.rs`) runs its jobs as JOBS.POLICY says. They are its
//! checkpoints (`db/checkpoint.rs`), its maintenance (`db/maintenance.rs`),
//! its log's syncs (`db/log_sync.rs`) and its scans' read-ahead
//! (`disk/buffer/ahead.rs`). They are also the folding of its assertions'
//! kept totals (`db/assertions/fold.rs`), the sweep writing its files again
//! in the formats its settings name (`db/rekey.rs`), the queue of
//! embeddings after commit (`db/embedding/queue.rs`) and the archive of its
//! log (`db/backup/archive.rs`), the count of the history its store keeps
//! (`disk/store/history.rs`), the watch of the memory limit its budgets
//! follow (`db/settings/memory.rs`), the look at its store's claim
//! (`db/backup.rs`), the flushes of its store's local journal
//! (`db/backup/journaled.rs`), and the asking of its branches' decisions
//! (`db/rollback/branch/outcome.rs`). This file also says how a program runs them, sees
//! them, and sets the policy.

use std::sync::Arc;
use std::time::Duration;

use super::Database;
use super::assertions::folded;
use super::backup::{Backups, archived};
use super::checkpoint::checkpointed;
use super::embedding::{EMBEDDING, embedded};
use super::log_sync::log_synced;
use super::maintenance::maintained;
use super::rekey::rekeyed;
use crate::error::Result;
use crate::error::{Code, SqlError};
use crate::memory::Follow;
use crate::settings::JOBS_POLICY;
use crate::threads::{BackgroundJob, JobAsker, JobHandle, JobId, JobInfo, JobPolicy, Jobs, Turn, Work};
use crate::value::Value;

/// Nanoseconds in a microsecond.
const NANOS_PER_MICRO: u64 = 1_000;

/// \[DESIGN\] What every job's label begins with (RULES.md D55).
pub const LABEL_PREFIX: &str = "turborel-";

/// The label of a database's checkpoint job and thread.
const CHECKPOINT: &str = "turborel-checkpoint";
/// The label of a database's maintenance job and thread.
const MAINTENANCE: &str = "turborel-maintenance";
/// The label of a database's job and thread syncing its log at a pace of
/// its own (LOG.SYNC_AFTER_MS).
const LOG_SYNC: &str = "turborel-log-sync";
/// The label of a database's job and thread reading ahead of its scans
/// (RULES.md D30).
const READ_AHEAD: &str = "turborel-read-ahead";
/// The label of a database's job and thread folding the rows of its
/// assertions' kept totals (RULES.md D51).
const ASSERTION_TOTALS: &str = "turborel-assertion-totals";
/// The label of a database's job and thread writing its files again in
/// the formats its settings name (RULES.md D48, `db/rekey.rs`).
const REKEY: &str = "turborel-rekey";
/// The label of a database's job and thread archiving its log (RULES.md
/// D163, `db/backup/archive.rs`).
const ARCHIVE: &str = "turborel-archive";
/// The label of a database's job and thread counting the bytes of the
/// history its store keeps, once after it opens (RULES.md D2533).
const HISTORY: &str = "turborel-history";
/// The label of a database's job and thread reading the memory limit its
/// budgets follow again, each second while one is followed (RULES.md
/// D2960).
const MEMORY: &str = "turborel-memory";
/// The label of a database's job and thread asking the anchor ranges of
/// its branches prepared with no link their transactions' decisions
/// (RULES.md D3777, `db/rollback/branch/outcome.rs`).
const BRANCH_OUTCOMES: &str = "turborel-branch-outcomes";
/// The label of a database's job and thread looking whether another opener
/// claimed its store's space, each STORAGE.FENCE_CHECK_MS while it holds
/// the claim (RULES.md D3540).
const FENCE: &str = "turborel-fence";
/// The label of a database's job and thread bringing its store up to the
/// journal that acknowledges its commits, each STORAGE.JOURNAL_FLUSH_MS
/// and once the journal is full (RULES.md D3592).
const JOURNAL: &str = "turborel-journal";
/// The label of a database's job and thread building again of their rows
/// the graph indexes a promotion or a recovery found cut (RULES.md D4288).
const INDEX_REBUILD: &str = "turborel-index-rebuild";
/// \[DESIGN\] How long after a failure, or a round that did no work while
/// some is still due, maintenance looks again unasked. It is a second,
/// as a freeze may be waiting out COLUMNSTORE.FREEZE_DELAY.
pub(super) const AGAIN: Duration = Duration::from_secs(1);
/// \[DESIGN\] (RULES.md D2960, D3940) How often the memory job reads the
/// limit again while one is followed, a second. A reading is a few small
/// files' reads, tens of microseconds, so the job costs a few parts in a
/// hundred thousand of a processor. A limit is changed by an operator or
/// an orchestrator, at a person's pace, and a pool shrinks over many
/// seconds of evictions, so a second is felt as at once, and a shorter
/// pace gains nothing the eviction would not lose.
pub(in crate::db) const WATCH: Duration = Duration::from_secs(1);

/// A database's jobs, its snapshots' (`State::jobs`), and the turn its
/// maintenance takes, so its thread and `Database::maintain` take turns.
pub(super) struct Background {
    jobs: Arc<Jobs>,
    checkpoint: JobId,
    maintenance: JobId,
    log_sync: JobId,
    read_ahead: JobId,
    folds: JobId,
    rekey: JobId,
    embedding: JobId,
    archive: JobId,
    history: JobId,
    memory: JobId,
    fence: JobId,
    journal: JobId,
    outcomes: JobId,
    rebuilds: JobId,
    pub(super) maintenance_turn: Turn,
    /// Its backups, archive and history (`db/backup.rs`).
    pub(super) backups: Arc<Backups>,
    /// What follows the memory limit (`db/settings/memory.rs`).
    pub(super) follow: Follow,
}

impl Background {
    /// The background work of a database whose snapshots share `jobs`, with
    /// its checkpoint, maintenance, log sync, read-ahead, folding, rekey,
    /// embedding, archive, history, memory, fence, journal, branch outcomes
    /// and index rebuild jobs added.
    pub(super) fn over(jobs: Arc<Jobs>, backups: Arc<Backups>) -> Background {
        let checkpoint = jobs.add(CHECKPOINT, Work::Own(checkpointed), None);
        let maintenance = jobs.add(MAINTENANCE, Work::Own(maintained), Some(AGAIN));
        let log_sync = jobs.add(LOG_SYNC, Work::Own(log_synced), None);
        let read_ahead = jobs.add(READ_AHEAD, Work::Own(read_queued), None);
        let folds = jobs.add(ASSERTION_TOTALS, Work::Own(folded), None);
        let rekey = jobs.add(REKEY, Work::Own(rekeyed), Some(AGAIN));
        let embedding = jobs.add(EMBEDDING, Work::Own(embedded), None);
        let archive = jobs.add(ARCHIVE, Work::Own(archived), Some(AGAIN));
        let history = jobs.add(HISTORY, Work::Own(history_counted), Some(AGAIN));
        let memory = jobs.add(MEMORY, Work::Own(memory_watched), Some(WATCH));
        let fence = jobs.add(FENCE, Work::Own(fence_checked), Some(AGAIN));
        let journal = jobs.add(JOURNAL, Work::Own(journal_flushed), Some(AGAIN));
        let outcomes = jobs.add(BRANCH_OUTCOMES, Work::Own(Database::ask_outcomes), Some(AGAIN));
        let rebuilds = jobs.add(INDEX_REBUILD, Work::Own(super::linked::rebuilt), Some(AGAIN));
        let turn = Turn::default();
        Background {
            jobs,
            checkpoint,
            maintenance,
            log_sync,
            read_ahead,
            folds,
            rekey,
            embedding,
            archive,
            history,
            memory,
            fence,
            journal,
            outcomes,
            rebuilds,
            maintenance_turn: turn,
            backups,
            follow: Follow::default(),
        }
    }
}

/// The read-ahead job's work. It reads the pages the database's scans
/// asked for into their pools (`AheadReader::read_queued`).
fn read_queued(db: &Database) -> Result<Option<Duration>> {
    db.snapshot()?.ahead.read_queued();
    Ok(None)
}

/// The memory job's work. It reads the limit the budgets follow again and
/// follows a change of it (`Database::watch_memory`).
fn memory_watched(db: &Database) -> Result<Option<Duration>> {
    db.watch_memory()
}

/// The fence job's work. It looks whether the database still holds its
/// store's claim, and asks to look again a period later while it does
/// (RULES.md D3540).
fn fence_checked(db: &Database) -> Result<Option<Duration>> {
    db.check_fence()
}

/// The journal job's work. It brings the store up to the journal, and asks
/// to again a period later while a journal acknowledges the database's
/// commits (RULES.md D3592).
fn journal_flushed(db: &Database) -> Result<Option<Duration>> {
    db.flush_journal()
}

/// The history job's work. It walks the store the database is kept on
/// and counts the bytes of its history, never on a reader's thread
/// (RULES.md D2533).
fn history_counted(db: &Database) -> Result<Option<Duration>> {
    db.background().backups.count_store_history()?;
    Ok(None)
}

impl Database {
    /// \[DESIGN\] Does now the background work due, as JOBS.POLICY MANUAL
    /// leaves it to the program to do. Each job runs until it is due no
    /// more. Under the other policies it runs too, taking turns with their
    /// threads.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. Else the first error of a
    /// job's work, the others told as events.
    pub fn run_due(&self) -> Result<()> {
        self.snapshot()?;
        self.background().jobs.run_due(self)
    }

    /// \[DESIGN\] Each job of background work, with its state. That is its
    /// label, whether it is due or running, whether a thread of its own runs
    /// it, how often it ran, and its last error.
    pub fn jobs(&self) -> Vec<JobInfo> {
        self.background().jobs.infos()
    }

    /// \[DESIGN\] Adds `job`, a plug-in's background work, to the
    /// database's jobs (RULES.md D55). It runs as JOBS.POLICY says once
    /// asked for (`request_job`), and is shown among them.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or the label does not
    /// begin with `turborel-`, or is one of its jobs' already.
    pub fn add_job(&self, job: Arc<dyn BackgroundJob>) -> Result<JobHandle> {
        self.snapshot()?;
        let label = job.label();
        let jobs = &self.background().jobs;
        if !label.starts_with(LABEL_PREFIX) || label.len() == LABEL_PREFIX.len() || jobs.has(label) {
            return Err(SqlError::new(
                Code::Api,
                format!("[DESIGN] RULES.md D55: a job is labelled turborel-<kind>, unlike any other of its database's, not {label}"),
            ));
        }
        Ok(JobHandle(jobs.add(label, Work::Plugin(job), None)))
    }

    /// \[DESIGN\] Asks for the plug-in's job `job`, `after` from now. Under
    /// AUTOMATIC its thread runs it then. Under MANUAL the program's next
    /// `run_due` does. Under PAUSED it runs once the policy changes.
    pub fn request_job(&self, job: JobHandle, after: Duration) {
        self.background().jobs.request_after(job.0, self, self.job_policy(), after);
    }

    /// \[DESIGN\] What asks for the plug-in's job `job` from a thread of
    /// the plug-in's own, holding the database weakly (RULES.md D55), as a
    /// transport's does (D57). It asks as `request_job` at once, and does
    /// nothing once the database is gone.
    pub fn job_asker(&self, job: JobHandle) -> JobAsker {
        JobAsker::new(self.downgrade(), job)
    }

    /// \[DESIGN\] Sets JOBS.POLICY to `policy`, as `set_setting` does. It is
    /// taken at once, threads started or stopped as it says.
    ///
    /// # Errors
    ///
    /// As `set_setting` fails.
    pub fn set_job_policy(&self, policy: JobPolicy) -> Result<()> {
        self.set_setting("JOBS.POLICY", &Value::Char(policy.word().into()))
    }

    /// JOBS.POLICY, as the database's settings say. It is AUTOMATIC once
    /// the database is closed.
    pub(super) fn job_policy(&self) -> JobPolicy {
        self.snapshot().map_or(JobPolicy::Automatic, |st| JobPolicy::of(st.settings.word(JOBS_POLICY)))
    }

    /// Takes JOBS.POLICY as it is, so a thread runs for each job due, or
    /// every thread is stopped.
    pub(super) fn apply_job_policy(&self) {
        let threaded = self.maintenance_threaded();
        self.background().jobs.apply(self, self.job_policy());
        self.maintenance_stopped(threaded);
    }

    /// Whether the maintenance job has a thread of its own.
    fn maintenance_threaded(&self) -> bool {
        self.background().jobs.threaded_now(self.background().maintenance)
    }

    /// \[DESIGN\] RULES.md D4265. If the maintenance job's thread, which it
    /// had (`threaded`), was stopped, a round of it that was to look again
    /// later never does. So a table still noted leaves the job due, as work
    /// asked for with no thread is, and a thread started again takes it.
    fn maintenance_stopped(&self, threaded: bool) {
        if threaded && !self.maintenance_threaded() && self.snapshot().is_ok_and(|st| st.tx.maintenance_due()) {
            self.request_maintenance();
        }
    }

    /// Has its scans' read-ahead read by its read-ahead job, asked for
    /// through the job seam (`request_job`) by its pools (RULES.md D30).
    pub(super) fn serve_read_ahead(&self) {
        if let Ok(st) = self.snapshot() {
            st.ahead.use_job(JobAsker::new(self.downgrade(), JobHandle(self.background().read_ahead)));
            // A read that makes maintenance wanted asks for its job so too (RULES.md D1212).
            st.work.maintenance().use_job(JobAsker::new(self.downgrade(), JobHandle(self.background().maintenance)));
        }
        // What answers the statistics plug-ins ask is served as the
        // database opens, as read-ahead is (RULES.md D279).
        self.serve_statistics();
    }

    /// Asks for the checkpoint job.
    pub(super) fn request_checkpoint(&self) {
        self.background().jobs.request(self.background().checkpoint, self, self.job_policy());
    }

    /// Asks for the job asking the decisions of branches with no link.
    pub(super) fn request_branch_outcomes(&self) {
        self.background().jobs.request(self.background().outcomes, self, self.job_policy());
    }

    /// Wakes the checkpoint job's thread `after` from now, to look whether a
    /// checkpoint came due by time (RULES.md D3960).
    pub(super) fn request_checkpoint_after(&self, after: Duration) {
        self.background().jobs.wake_after(self.background().checkpoint, self, self.job_policy(), after);
    }

    /// Asks for the job reading the memory limit again.
    pub(super) fn request_memory_watch(&self) {
        self.background().jobs.request(self.background().memory, self, self.job_policy());
    }

    /// Asks for the maintenance job.
    pub(super) fn request_maintenance(&self) {
        self.background().jobs.request(self.background().maintenance, self, self.job_policy());
    }

    /// Asks for the index rebuild job (RULES.md D4288).
    pub(super) fn request_rebuilds(&self) {
        self.background().jobs.request(self.background().rebuilds, self, self.job_policy());
    }

    /// Asks for the maintenance job, `after` from now.
    pub(super) fn request_maintenance_after(&self, after: Duration) {
        self.background().jobs.request_after(self.background().maintenance, self, self.job_policy(), after);
    }

    /// Asks for the job folding kept totals, if a table of them has rows to
    /// fold (`db/assertions/fold.rs`).
    pub(super) fn fold_if_due(&self) {
        if self.snapshot().is_ok_and(|st| st.tx.folds_due()) {
            self.background().jobs.request(self.background().folds, self, self.job_policy());
        }
    }

    /// What is due as the database opens. That is the maintenance its tables
    /// have due, as of rows to freeze, and their zones' once one is asked
    /// for (`engine/rows/zones/cold.rs`, RULES.md D1212). It is also the
    /// queue of embeddings after commit, if a column waits for it, the count
    /// of the history a store keeps (RULES.md D2533), the look at its
    /// claim (RULES.md D3540), and the flushes of its journal (RULES.md
    /// D3592).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(super) fn due_at_open(&self) -> Result<()> {
        let st = self.snapshot()?;
        st.note_due_maintenance();
        self.maintain_if_due();
        if st.queue_due() {
            st.embedders.watch();
            self.request_embedding();
        }
        if self.background().backups.on_store() {
            self.background().jobs.request(self.background().history, self, self.job_policy());
            self.background().jobs.request(self.background().fence, self, self.job_policy());
            self.journal_at_open();
        }
        Ok(())
    }

    /// Asks for a flush of the journal of its store (RULES.md D3592).
    pub(super) fn request_journal_flush(&self) {
        self.background().jobs.request(self.background().journal, self, self.job_policy());
    }

    /// What a commit that wrote the tables `tables`, its record at `at`
    /// if it logged one, leaves due. That may be a checkpoint, a fold of
    /// kept totals, the queue of embeddings after commit of those tables,
    /// and a sync of the log.
    pub(super) fn written(&self, tables: &[crate::catalog::QualifiedName], at: Option<crate::log::Lsn>) {
        self.checkpoint_if_due(at);
        self.fold_if_due();
        if let Ok(st) = self.snapshot()
            && st.embedders.watching()
            && !super::embedding::in_round()
        {
            st.embedders.mark(tables);
        }
        self.request_embedding();
        self.sync_log_if_due();
    }

    /// Asks for the queue of embeddings after commit, if a column has been
    /// embedded after commit or of a model's version since the database
    /// opened (`db/embedding/queue.rs`).
    pub(super) fn request_embedding(&self) {
        if self.snapshot().is_ok_and(|st| st.embedders.watching()) {
            self.background().jobs.request(self.background().embedding, self, self.job_policy());
        }
    }

    /// Asks for the job writing the files again in the formats the settings
    /// name (`db/rekey.rs`).
    pub(super) fn request_rekey(&self) {
        self.background().jobs.request(self.background().rekey, self, self.job_policy());
    }

    /// Asks for the archive job, `after` from now.
    pub(super) fn request_archive(&self, after: Duration) {
        self.background().jobs.request_after(self.background().archive, self, self.job_policy(), after);
    }

    /// Asks for the log sync job, `after` from now.
    pub(super) fn request_log_sync(&self, after: Duration) {
        self.background().jobs.request_after(self.background().log_sync, self, self.job_policy(), after);
    }

    /// \[EXTENSION\] Clocks this thread's CPU time as the database's, while
    /// the value returned is held, as a server's thread that serves the
    /// database alone does (RULES.md D3570). It is read as it begins and
    /// as it is dropped, which it is to be on this thread, and never by a
    /// statement. None where the system tells no thread's CPU time.
    pub fn cpu_clocked(&self) -> Option<crate::threads::Clocked> {
        self.background().jobs.workers().clocks().clocked()
    }

    /// \[EXTENSION\] The microseconds of CPU the database's own threads
    /// spent, those that ended and those that run, from when it was made,
    /// none where it is not known (RULES.md D3570).
    pub fn cpu_micros(&self) -> Option<u64> {
        self.background().jobs.workers().clocks().nanos().and_then(|n| n.checked_div(NANOS_PER_MICRO))
    }

    /// Stops and joins every job's thread, as the database closes. None
    /// starts until `background_reopened`.
    pub(super) fn background_closing(&self) {
        let threaded = self.maintenance_threaded();
        self.background().jobs.closing(self);
        self.maintenance_stopped(threaded);
        if let Ok(st) = self.snapshot() {
            st.jobs.workers().stop();
        }
    }

    /// Lets the jobs start again, as JOBS.POLICY says, after a close failed.
    pub(super) fn background_reopened(&self) {
        self.background().jobs.reopened(self, self.job_policy());
    }
}

// Unit tests of the maintenance job stopped (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::QualifiedName;
    use crate::threads::JobState;

    /// Verifies: [DESIGN] RULES.md D4265, D2810. A round of the
    /// maintenance job that looked again later counts as asked, a table
    /// noted. PAUSED stops its thread, and the job is due, not idle, so
    /// AUTOMATIC starts its thread again.
    #[test]
    fn a_stopped_maintenance_thread_leaves_its_noted_tables_due() {
        let db = Database::new();
        db.request_maintenance();
        let began = std::time::Instant::now();
        let state = |of: &Database| of.jobs().into_iter().find(|j| j.label == MAINTENANCE).unwrap();
        while !(state(&db).state == JobState::Idle && state(&db).threaded && state(&db).runs >= 1) {
            assert!(began.elapsed() < Duration::from_secs(30), "{:?}", state(&db));
            std::thread::sleep(Duration::from_millis(5));
        }
        let st = db.snapshot().unwrap();
        st.tx.note_maintenance(&QualifiedName { auth: "A".into(), ident: "T".into() });
        st.tx.maintenance_looks_again();
        assert!(!st.tx.ask_maintenance(), "no end asks while it looks again");
        db.set_job_policy(JobPolicy::Paused).unwrap();
        let paused = state(&db);
        assert_eq!((paused.state, paused.threaded), (JobState::Due, false));
        db.set_job_policy(JobPolicy::Automatic).unwrap();
        assert!(state(&db).threaded, "started again for the work due");
    }
}
