//! \[DESIGN\] What a session does now, and what its statements have done
//! (RULES.md D520, D521), kept in its `Stop` because what reads it, a
//! server's INFORMATION_SCHEMA.CONNECTIONS or the database's
//! STATEMENT_STATISTICS, reaches a session only through it, and its
//! transaction and lock waits reach it there too.
//!
//! * The statement it runs now, or ran last, and when it began. Its text
//!   is made once for a prepared statement and once for each text run
//!   directly (`Activity::text_of`).
//! * Its open transaction and when it began, set as the transaction
//!   begins and ends (`Stops::insert`, `Stops::remove`).
//! * What it waits on. That is a lock and the transaction holding it, set
//!   as a wait begins and cleared as it ends (`txn/locks.rs`,
//!   `txn/row_waits.rs`), or the log's sync (`txn/logging.rs`).
//! * The rows its scans read and the bytes its work areas spilled, from
//!   its start. Each is one count, which a statement's tally and EXPLAIN
//!   ANALYZE both read as differences.
//! * Its counts of rows read and written and of when its last call ended,
//!   which the database sums over its sessions (`counts.rs`, RULES.md
//!   D1487).
//! * \[EXTENSION\] The progress of its statements running, each node of
//!   their plans that counts with its rows done and estimated, listed
//!   while its statement holds it (`exec/progress.rs`, RULES.md D2641).
//! * The tally of its statements, by text and user (`Tallies`). Only the
//!   session writes it, so a statement's end takes a lock no other session
//!   takes but while STATEMENT_STATISTICS is read.
//! * The time it waited, by kind, from its start (RULES.md D2543). A lock's
//!   wait and the log's sync are timed on the thread that waits, from
//!   `waits_for_lock` or `waits_for_io` to `woke`. A server's wait for a
//!   worker is told by the server before the request it ran is done
//!   (`worker_waited`), and taken by the statement whose work begins next.
//! * The plan its statement running read or changed rows by, as a plan
//!   identifier (`planned`, RULES.md D2545), and which of its statements
//!   read the thread's CPU clock (`sampled`, RULES.md D2542).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::TxId;
use crate::exec::progress::{self, Held, Paced, Progress, Watched};
use crate::hash::xxhash::{Xxh3Map, xxh3_64};
use crate::physical::Plan;
use crate::sync::lock_builtin;
use crate::system::Text;
use crate::threads::meter;

mod counts;
mod sampling;
mod tallies;

pub use counts::{Counted, SessionCounts};
pub use sampling::CPU_EVERY;
pub use tallies::{BUCKETS, Spent, Tallied, Tallies, Tally, bucket_of, bucket_upper};

/// \[DESIGN\] How many texts run directly a session keeps the normalization
/// of. Past them all are dropped at once, as a session running many texts
/// once each gains nothing from keeping them.
const TEXTS_KEPT: usize = 256;

/// What a session waits on, if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waiting {
    /// A lock of a table, or a row, `what`, which the transaction `holder`
    /// holds.
    Lock {
        /// The table or row waited for, as a refusal of the wait names it.
        what: String,
        /// The transaction holding it, the first if several do.
        holder: TxId,
    },
    /// The log's sync, of its commit or of a commit it read.
    Io,
}

/// The values of `Waiting` as one atomic holds them.
const NOT_WAITING: u8 = 0;
/// See [`NOT_WAITING`].
const WAITING_LOCK: u8 = 1;
/// See [`NOT_WAITING`].
const WAITING_IO: u8 = 2;

/// What a session does now, as `Activity::now` reads it.
#[derive(Debug, Clone)]
pub struct Now {
    /// The statement it runs or ran last, and when it began, as a
    /// timestamp's instant (`value::datetime::Now::utc`).
    pub statement: Option<(Arc<Text>, i64)>,
    /// Its open transaction, and when it began.
    pub transaction: Option<(TxId, i64)>,
    /// What it waits on.
    pub waiting: Option<Waiting>,
}

/// What a session does now, and what its statements did.
#[derive(Debug, Default)]
pub struct Activity {
    /// The statement it runs or ran last, and when it began.
    statement: Mutex<Option<(Arc<Text>, i64)>>,
    /// Its open transaction, 0 for none.
    transaction: AtomicU64,
    /// When it began.
    transaction_began: AtomicI64,
    /// What it waits on, as `NOT_WAITING` and the values after it say.
    waiting: AtomicU8,
    /// The lock it waits for, and the transaction holding it.
    lock: Mutex<Option<(String, TxId)>>,
    /// The rows its scans read and its data changes wrote, and when its
    /// last call ended, shared with the database's sum of them.
    counts: Arc<SessionCounts>,
    /// Whether `counts` is listed with the database's.
    counted: AtomicBool,
    /// The bytes its work areas spilled.
    spilled: AtomicU64,
    /// The tally of its statements.
    tallies: Arc<Mutex<Tallies>>,
    /// Whether `tallies` is listed with the database's (`Statements`).
    listed: AtomicBool,
    /// The texts run directly that it keeps, by the hash of their SQL.
    texts: Mutex<Xxh3Map<u64, Arc<Text>>>,
    /// The user its statements last ran as.
    user: tallies::User,
    /// The nanoseconds it waited for a lock, and for the log's sync.
    waited: [AtomicU64; 2],
    /// The nanoseconds a server's request waited for a worker, told and not
    /// yet taken by a statement's work.
    worker: AtomicU64,
    /// The plan identifier of the rows its running statement read or
    /// changed first, 0 for none yet.
    plan: AtomicU64,
    /// Which of its statements read the CPU clock.
    sampling: sampling::Sampling,
    /// \[EXTENSION\] Whether its running statement is the first run of its
    /// text its tallies count, which notes its plan as one that reads the
    /// CPU clock does (RULES.md D3578).
    noting: AtomicBool,
    /// \[EXTENSION\] The text and user its tallies were last found to
    /// count, mixed into one number, so a run of the same statement as the
    /// last takes no lock to tell it is not the first (RULES.md D3578).
    tallied: AtomicU64,
    /// \[EXTENSION\] The progress of its statements running, each listed
    /// while its statement holds it (RULES.md D2641).
    watched: Mutex<Vec<Weak<Watched>>>,
}

impl Activity {
    /// The text of `sql`, run directly. It is made once while it is kept, by
    /// `make`, which may normalize it from tokens lexed already.
    pub fn text_of(&self, sql: &str, make: impl FnOnce() -> Text) -> Arc<Text> {
        let hash = xxh3_64(sql.as_bytes());
        let mut texts = lock_builtin(&self.texts);
        if let Some(text) = texts.get(&hash).filter(|t| t.raw() == sql) {
            return Arc::clone(text);
        }
        if texts.len() >= TEXTS_KEPT {
            texts.clear();
        }
        let text = Arc::new(make());
        texts.insert(hash, Arc::clone(&text));
        text
    }

    /// The statement `text` began at `utc`.
    pub fn began(&self, text: &Arc<Text>, utc: i64) {
        let mut statement = lock_builtin(&self.statement);
        // The same text again takes no count of it, which other sessions
        // may share.
        if let Some((had, at)) = statement.as_mut()
            && Arc::ptr_eq(had, text)
        {
            *at = utc;
            return;
        }
        *statement = Some((Arc::clone(text), utc));
    }

    /// The transaction `tx` began, in the statement running.
    pub(crate) fn began_transaction(&self, tx: TxId) {
        let utc = lock_builtin(&self.statement).as_ref().map_or(0, |s| s.1);
        self.transaction_began.store(utc, Ordering::Relaxed);
        self.transaction.store(tx, Ordering::Release);
    }

    /// The transaction `tx` ended, if it is the open one.
    pub(crate) fn ended_transaction(&self, tx: TxId) {
        // Another may have begun since, of a session that ended this one
        // on another thread. That one stays.
        let _ = self.transaction.compare_exchange(tx, 0, Ordering::AcqRel, Ordering::Relaxed);
    }

    /// A wait for `what`, which `holder` holds, begins, on this thread.
    pub(crate) fn waits_for_lock(&self, what: String, holder: TxId) {
        *lock_builtin(&self.lock) = Some((what, holder));
        meter::wait_began();
        self.waiting.store(WAITING_LOCK, Ordering::Release);
    }

    /// A wait for the log's sync begins, on this thread.
    pub(crate) fn waits_for_io(&self) {
        meter::wait_began();
        self.waiting.store(WAITING_IO, Ordering::Release);
    }

    /// The wait ended, on the thread it began on, and its time is added to
    /// those of its kind (RULES.md D2543).
    pub(crate) fn woke(&self) {
        let kind = self.waiting.swap(NOT_WAITING, Ordering::AcqRel);
        let Some(took) = meter::wait_ended() else { return };
        let at = match kind {
            WAITING_LOCK => 0,
            WAITING_IO => 1,
            _ => return,
        };
        if let Some(waited) = self.waited.get(at) {
            waited.fetch_add(u64::try_from(took.as_nanos()).unwrap_or(u64::MAX), Ordering::Relaxed);
        }
    }

    /// The nanoseconds it waited for locks and for the log's sync, from its
    /// start.
    pub fn waited(&self) -> (u64, u64) {
        let [lock, io] = &self.waited;
        (lock.load(Ordering::Relaxed), io.load(Ordering::Relaxed))
    }

    /// \[EXTENSION\] A server's request of the session waited `nanos` for a
    /// worker before it ran, in place of a wait told before and not taken
    /// (RULES.md D2543).
    pub fn worker_waited(&self, nanos: u64) {
        self.worker.store(nanos, Ordering::Relaxed);
    }

    /// The nanoseconds told by `worker_waited` and not yet taken, taken now.
    pub(crate) fn take_worker_wait(&self) -> u64 {
        if self.worker.load(Ordering::Relaxed) == 0 { 0 } else { self.worker.swap(0, Ordering::Relaxed) }
    }

    /// \[EXTENSION\] The statement running read or changed rows by a kept
    /// plan of identifier `plan`, kept if it is its first (RULES.md D2545).
    pub(crate) fn planned(&self, plan: u64) {
        if self.plan.load(Ordering::Relaxed) == 0 {
            self.plan.store(plan.max(1), Ordering::Relaxed);
        }
    }

    /// \[EXTENSION\] The statement running read or changed rows by a plan
    /// not kept, whose identifier `id` makes. It is made only if the
    /// statement is one that reads the CPU clock, or the first run of its
    /// text its session tallies (RULES.md D3578), and noted no plan before,
    /// so no other statement hashes its plan (RULES.md D2545). The
    /// identifier made, if it is, so the statement lists it with
    /// STATEMENT_PLANS (RULES.md D3573). So a tally's first run gives it its
    /// plan, listed as it is noted.
    pub(crate) fn planned_by(&self, id: impl FnOnce() -> u64) -> Option<u64> {
        let noting = self.sampling.reading() || self.noting.load(Ordering::Relaxed);
        if !noting || self.plan.load(Ordering::Relaxed) != 0 {
            return None;
        }
        let made = id().max(1);
        self.plan.store(made, Ordering::Relaxed);
        Some(made)
    }

    /// \[EXTENSION\] The user its statements last ran as, if any, which a
    /// plan it lists with STATEMENT_PLANS names (RULES.md D3573).
    pub(crate) fn user_name(&self) -> Option<Arc<str>> {
        tallies::user_of(&self.tallies)
    }

    /// The plan identifier its running statement noted, 0 for none, and
    /// none noted from now.
    pub(crate) fn take_plan(&self) -> u64 {
        if self.plan.load(Ordering::Relaxed) == 0 { 0 } else { self.plan.swap(0, Ordering::Relaxed) }
    }

    /// Whether the statement timed at `now` reads the thread's CPU clock,
    /// about one in each `every`, a new session's first countdown drawn
    /// from the database's mean `learnt` (`activity/sampling.rs`, RULES.md
    /// D2542, D2546, D2892).
    pub(crate) fn sampled(&self, now: std::time::Instant, (every, learnt): (std::time::Duration, &AtomicU64)) -> bool {
        self.sampling.sampled(now, every, learnt)
    }

    /// The statement running has ended, and reads the CPU clock no more.
    pub(crate) fn sample_ended(&self) {
        self.sampling.ended();
    }

    /// `rows` more rows read by its scans.
    pub(crate) fn read(&self, rows: u64) {
        self.counts.read(rows);
    }

    /// `rows` more rows written by a data change, as its ROW_COUNT says.
    pub(crate) fn wrote(&self, rows: usize) {
        self.counts.wrote(rows);
    }

    /// Its last call ended at `utc`, a timestamp's instant.
    pub(crate) fn ended_at(&self, utc: i64) {
        self.counts.ended_at(utc);
    }

    /// Its counts, and whether this is the first time they are asked to be
    /// listed with the database's.
    pub(crate) fn counted(&self) -> (&Arc<SessionCounts>, bool) {
        let first = if self.counted.load(Ordering::Relaxed) { false } else { !self.counted.swap(true, Ordering::Relaxed) };
        (&self.counts, first)
    }

    /// `bytes` more bytes put in a work area's spill area.
    pub(crate) fn spilled(&self, bytes: usize) {
        self.spilled.fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// The rows read and the bytes spilled from its start.
    pub fn counts(&self) -> (u64, u64) {
        (self.counts.rows_read(), self.spilled.load(Ordering::Relaxed))
    }

    /// What it does now.
    pub fn now(&self) -> Now {
        let statement = lock_builtin(&self.statement).clone();
        let tx = self.transaction.load(Ordering::Acquire);
        let transaction = (tx != 0).then(|| (tx, self.transaction_began.load(Ordering::Relaxed)));
        let waiting = match self.waiting.load(Ordering::Acquire) {
            WAITING_LOCK => lock_builtin(&self.lock).clone().map(|(what, holder)| Waiting::Lock { what, holder }),
            WAITING_IO => Some(Waiting::Io),
            _ => None,
        };
        Now { statement, transaction, waiting }
    }

    /// \[EXTENSION\] The progress its statement about to run `plan`
    /// counts, listed while the statement holds it, its plan's identifier
    /// the one the statement noted (RULES.md D2641). None if no node of
    /// the plan counts.
    pub(crate) fn watch(&self, plan: &Plan, pace: &Paced) -> Option<Held> {
        let began = || lock_builtin(&self.statement).as_ref().map_or(0, |s| s.1);
        // A plan its meter did not hash is hashed in the walk that gives its
        // nodes their counts, as its progress is named by it whether its
        // statement was sampled or not (RULES.md D2641). A plan no node of
        // which counts takes neither lock.
        let watched = progress::watched(plan, self.plan.load(Ordering::Relaxed), began, Some(pace))?;
        Some(self.watching(watched))
    }

    /// \[EXTENSION\] The progress of its statement's index build or load,
    /// `kind`, of rows `estimated` if known, counted by up to `threads`
    /// threads at once, listed while it is held (RULES.md D2643, D2644).
    pub(crate) fn watch_one(&self, kind: &'static str, (estimated, threads): (Option<u64>, usize), pace: &Paced) -> Held {
        let began = lock_builtin(&self.statement).as_ref().map_or(0, |s| s.1);
        self.watching(progress::single(kind, (estimated, began), threads, Some(pace)))
    }

    /// \[EXTENSION\] Lists `watched`, the progress of a statement running,
    /// while the hold it gives is held (RULES.md D4215). Those no longer
    /// held are forgotten.
    fn watching(&self, watched: Arc<Watched>) -> Held {
        let mut listed = lock_builtin(&self.watched);
        listed.retain(|w| w.upgrade().is_some_and(|w| !w.ended()));
        listed.push(Arc::downgrade(&watched));
        Held::new(watched)
    }

    /// \[EXTENSION\] The progress of each node of its statements running,
    /// read without stopping them (RULES.md D2641). A statement that let
    /// its progress go shows none, though the counts outlive it a moment
    /// (RULES.md D4215).
    pub fn progress(&self) -> Vec<Progress> {
        let held: Vec<Arc<Watched>> = lock_builtin(&self.watched).iter().filter_map(Weak::upgrade).filter(|w| !w.ended()).collect();
        held.iter().flat_map(|w| w.progress()).collect()
    }

    /// Its tallies, and whether this is the first time they are asked to
    /// be listed with the database's.
    pub fn tallies(&self) -> (&Arc<Mutex<Tallies>>, bool) {
        let first = if self.listed.load(Ordering::Relaxed) { false } else { !self.listed.swap(true, Ordering::Relaxed) };
        (&self.tallies, first)
    }
}
