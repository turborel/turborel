//! The transaction coordinator. It begins transactions, locks tables, keeps
//! the undo log, and commits or rolls back across storage engines.
//!
//! The standard requires the following [X3.135-1986 §4.16].
//! * A transaction is "atomic with respect to recovery and concurrency".
//! * COMMIT makes its changes permanent, and ROLLBACK cancels them all
//!   [X3.135-1986 §8.2 GR3, §8.9 GR1].
//! * Concurrent execution is serializable, and a transaction's changes are
//!   invisible to others until it commits.
//! * A statement that fails has its changes canceled, and the transaction
//!   continues [X3.135-1986 §7.3 GR3b i].
//! * A transaction starts with the first statement when none is active
//!   [X3.135-1986 §7.3 GR2a].
//!
//! \[DESIGN\] How these hold depends on the storage, so the work is split.
//! Each storage engine declares `TxCapabilities`. The coordinator owns the
//! lifecycle (ids, participants, savepoints, commit protocol). It supplies
//! defaults, so a simple engine gets correct behaviour for free.
//!
//! * With `Undo::Log` the coordinator keeps an undo log of inverse
//!   operations. With `Undo::Native` the engine keeps its own, through
//!   `TableStorage::savepoint`, `rollback_to` and `rollback`.
//! * With `Concurrency::Coordinator` the coordinator takes table locks held
//!   to the end of the transaction. This is strict two-phase locking, which
//!   gives serializable execution. With `Concurrency::Engine` the engine
//!   isolates transactions itself and says whether that is serializable.
//!
//! Index changes always go through the undo log, so indexes roll back with
//! the rows they point to, whatever the engine.
//!
//! Time is logical (RULES.md D29). Commit timestamps come from one counter, so every engine agrees on commit
//! order, and transaction ids from another (`txn/clock.rs`). A transaction reads as of its snapshot, the
//! highest timestamp below which every commit has finished and is durable. So a commit not yet in every
//! engine never shows mid-transaction. The oldest open snapshot is the horizon. Versions no snapshot at or
//! after it can read are removed (`TableStorage::gc`). A transaction's end collects a table it joined only once
//! the table's batch is long due. The maintenance job's pass, a served session after its reply, a checkpoint and
//! a close collect too (RULES.md D920, D925).
//!
//! The participants of a transaction are the tables whose engine it has begun. It begins one on its first
//! write to an `Undo::Native` or `Concurrency::Engine` engine, and on its first read from a
//! `Concurrency::Engine` one, which must check at commit what was read. Commit is two-phase across them. The
//! transaction takes its commit timestamp, and every participant must `validate` at it before any is told to
//! `commit` at it. If one refuses, everything is rolled back. A transaction that wrote nothing commits at its
//! snapshot, with no timestamp and no validation. It read one committed state, so it is serializable there.
//!
//! \[EXTENSION\] Below SERIALIZABLE [ISO/IEC 9075:1992 §4.28, §14.1 GR5], a transaction reads in one of two
//! ways (`Reading`). REPEATABLE READ reads at its one snapshot. READ COMMITTED and READ UNCOMMITTED read at a
//! snapshot taken as each statement begins, while the session has no cursor open. Either way its reads are
//! not checked at commit, except those made while constraints are checked and referential actions run, which
//! are serializable at every level [§4.28]. The participants are told how it reads
//! (`TableStorage::read_mode`). An engine that ignores this, or leaves concurrency to the coordinator, reads
//! as SERIALIZABLE.
//!
//! A conflicting lock request is refused or waits, as `LockWait` says. A
//! wait that would deadlock is refused (`txn/locks.rs`, RULES.md D28).
//!
//! Transactions share little (RULES.md D29). They share the clock, which keeps the timestamps in use without
//! a global lock (`txn/clock.rs`), each table's lock, the graph of who waits for whom, and a few maps held
//! only for an insert or a removal. A transaction's undo log and bookkeeping are its own (`Txn`), so
//! transactions on different tables take no lock in common.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;

use crate::catalog::QualifiedName;
use crate::error::{Result, SqlError};
use crate::log::{Log, Lsn};
use crate::sync::{Alone, Gate, lock, lock_builtin};

mod access;
mod begin;
pub(crate) mod branches;
mod capabilities;
mod clock;
mod collect;
mod defining;
mod durable;
mod end;
pub(crate) mod escrow;
mod followed;
mod group;
mod kept;
mod lobs;
mod locks;
mod logging;
mod marks;
mod modes;
mod owed;
mod pending;
mod reading;
mod release;
mod reuse;
mod row_waits;
mod savepoints;
mod service;
mod spanned;
mod stop;
mod undo;
mod write;
#[cfg(feature = "test-hooks")]
pub use write::on_row_logged;
#[cfg(feature = "test-hooks")]
pub(crate) use write::row_logged;
pub(crate) mod writing;

pub(crate) use begin::Origin;
pub use capabilities::{Concurrency, Persistence, Policy, TxCapabilities, Undo};
use clock::Clock;
pub(crate) use collect::remove_entries;
pub(crate) use followed::{Covered, Ended, Followed, FollowedRecords, Following};
pub(crate) use kept::Sharing;
use locks::WaitsFor;
pub use locks::{Damage, STOP_POLL};
pub(crate) use locks::{TableCounts, TableLock, Wrote, counted_stripes};
pub(crate) use logging::Held;
pub(crate) use marks::Mark;
pub use modes::{LockMode, LockWait, SessionEnd};
pub(crate) use pending::HELD_BYTES;
use pending::{First, LogPos, Pending};
pub use reading::{ReadMode, Reading};
pub(crate) use reuse::Begins;
use stop::Stops;
pub(crate) use stop::Window;
pub use stop::{
    Activity, BUCKETS, CPU_EVERY, Counted, MAX_NOTES, Now, Served, SessionCounts, Spent, Stop, Tallied, Tallies, Tally, Waiting, bucket_of,
    bucket_upper,
};
pub(crate) use stop::{checked, counted, counted_for, counted_scan, debuggers_attached, watched_scan};
use undo::UndoLog;

/// How a transaction begins. It holds whether the transaction waits for
/// locks, how it reads, and what cancels its statements.
pub(crate) type Beginning = (LockWait, Reading, Arc<Stop>);
pub(crate) use undo::{Joined, UndoEntry, UndoSpace};
pub(crate) use write::Again;

/// \[DESIGN\] A logical timestamp (RULES.md D29). It is a value of the
/// counter that orders the commits of a database's transactions, and
/// snapshots are read at it. It never goes backwards and is never
/// wall-clock time.
pub type Timestamp = u64;

/// A transaction's id. Ids are given in the order transactions begin and
/// never reused within a database. They order nothing against timestamps.
pub type TxId = u64;

/// \[DESIGN\] The transaction id that names no transaction. It marks a read
/// of the latest committed state outside any transaction, as when an index
/// is built. No transaction is given this id.
pub const NO_TRANSACTION: TxId = 0;
/// \[EXTENSION\] The commit timestamp a branch over ranges is validated at as it prepares, before its own is known (RULES.md D3776).
pub const PREPARED: Timestamp = Timestamp::MAX;
/// The id of the first transaction the coordinator starts.
const FIRST_TRANSACTION: TxId = 1;

/// A transaction's own bookkeeping, which only its session touches.
#[derive(Default)]
pub(crate) struct TxState {
    undo: UndoLog,
    /// The tables whose engine has begun it, in the order they joined. These
    /// are the participants in commit and rollback. Each is held by the
    /// storage it joined, so a table dropped or given a new generation
    /// meanwhile ends there too.
    joined: Vec<Joined>,
    /// Where the current statement's undo entries begin.
    statement_start: usize,
    /// Savepoints taken in `Undo::Native` engines during the current statement.
    statement_savepoints: Vec<(Joined, u64)>,
    /// The table locks it holds, released when it ends.
    held: Vec<Arc<TableLock>>,
    /// The escrows of the tables it reserved increments in (RULES.md D452).
    escrowed: Vec<Arc<escrow::Escrow>>,
    /// Whether it wrote a change to the log, so its end must be logged too.
    logged: bool,
    /// The snapshots it read at before its current one that it keeps
    /// counted open until it ends, as a locator holds a value read at one
    /// (`Txn::pin_snapshot`, RULES.md D79).
    pinned: Vec<Timestamp>,
    /// The place of the current statement's first change in the log.
    statement_from: Option<LogPos>,
    /// The place in the log of the first change of each mark open within
    /// the current statement, innermost last (`txn/marks.rs`).
    marks_from: Vec<Option<LogPos>>,
    /// Its savepoints (`txn/savepoints.rs`).
    savepoints: savepoints::Savepoints,
    /// Whether it has written a table. One that has not commits at its
    /// snapshot, without validation (`State::commit`).
    wrote: bool,
    /// Each table it wrote, with its lock, and the generation of the
    /// definitions it first wrote it under (`Txn::check_definitions`).
    written: Vec<(QualifiedName, Arc<TableLock>, u64)>,
    /// Why it can only roll back, if it can. A statement of it was undone
    /// but could not be logged as undone (`txn/logging.rs`), or could not
    /// be undone. Committing would then commit what was left of it
    /// (RULES.md D19).
    doomed: Option<&'static str>,
    /// The commit timestamp it took and committed nothing at, 0 for none.
    /// Its abort record names it (RULES.md D1501).
    abandoned: Timestamp,
    /// \[EXTENSION\] Of a branch prepared, the global timestamp of its transaction's commit, which its commit record names (RULES.md D3777).
    global: Timestamp,
    /// \[EXTENSION\] Its branches on other ranges, once a statement opens one (`txn/spanned.rs`).
    spanned: Option<crate::span::branches::Spanned>,
    /// The state of the first unrecoverable error a statement of it failed
    /// with, such as a refused conflict (RULES.md D1415). Its session's end
    /// then rolls it back.
    unrecoverable: Option<crate::error::SqlState>,
    /// Whether the first table it wrote was of a `Persistence::External`
    /// engine, once it wrote one. A later write of the other kind mixes
    /// them (`txn/logging.rs`).
    first_write_external: Option<bool>,
    /// Whether it wrote a table of an engine that makes its own writes
    /// durable (`Persistence::Forced`). Its records are then written as
    /// made, before the engine's writes can be (`txn/pending.rs`).
    forced: bool,
    /// The rows whose entry in a unique index was the key's only one as it
    /// was last inserted (`Index::insert_alone`), keyed by the index's name.
    /// A statement's end need look for no other row with their keys
    /// (`db/assignment.rs`).
    alone: HashMap<String, HashSet<crate::storage::RowId>>,
    /// For each table of an assertion's kept totals, and each form, the row
    /// it wrote of its change. Each statement's change is added to that row
    /// (`db/assertions/kept.rs`).
    kept_rows: HashMap<(QualifiedName, usize), crate::storage::RowId>,
}

/// \[DESIGN\] What every snapshot of a database shares about transactions.
/// That is the clock that numbers them and gives their logical timestamps
/// (RULES.md D29, `txn/clock.rs`), how many are open, and who waits for
/// whom.
pub(crate) struct Transactions {
    /// The clock, which counts the transactions open too.
    clock: Clock,
    /// For each waiting transaction, the transactions it waits for.
    waits_for: Mutex<WaitsFor>,
    /// Taken by every change a checkpoint writes (`db/checkpoint.rs`).
    pub(crate) gate: Gate,
    /// \[DESIGN\] Whether a definition is logged and not yet published
    /// (`txn/defining.rs`, RULES.md D4147).
    defining: AtomicBool,
    /// The position of the first record of each open transaction that
    /// logged one. Recovery from a checkpoint begins reading there.
    firsts: Mutex<BTreeMap<TxId, First>>,
    /// Row changes logged since the database was opened.
    pub(crate) logged: Alone<AtomicU64>,
    /// The records open transactions hold (`txn/pending.rs`).
    pending: Pending,
    /// How many of the row changes logged the last checkpoint taken holds.
    /// Those after it count toward the next (CHECKPOINT.AFTER_CHANGES).
    checkpointed: AtomicU64,
    /// The log's position the checkpoint being taken holds through, 0 for none.
    capturing_at: AtomicU64,
    /// The position the last checkpoint taken held through, 0 for none. The
    /// log's bytes since a checkpoint count from it (RULES.md D1137, D1231).
    checkpointed_at: AtomicU64,
    /// Index builds under way, which a checkpoint waits for. A checkpoint
    /// records only indexes ready to be read (`Database::create_index`).
    builds: Mutex<usize>,
    /// Signalled when a build ends.
    built: Condvar,
    /// The failure of the log that stopped the database's changes, if one
    /// did. It is a failed sync or a failed append of an abort record
    /// (`txn/logging.rs`).
    stopped: Mutex<Option<SqlError>>,
    /// Whether `stopped` holds a failure, read without its lock.
    stopping: Alone<AtomicBool>,
    /// The end of this service, after which its files make none of the
    /// database's own (RULES.md D3824).
    files_end: Arc<crate::files::ServiceEnd>,
    /// The commits written to the log but not yet synced, under
    /// LOG.COMMIT_SYNC OFF, if any (`txn/logging.rs`).
    unsynced: Mutex<Option<logging::Unsynced>>,
    /// What holds the database's changes beside a failed sync, if anything
    /// does (`txn/logging.rs`, RULES.md D57).
    held: Mutex<Option<Held>>,
    /// Whether `held` holds something, read without its lock.
    holding: Alone<AtomicBool>,
    /// The records of each transaction of a followed log not yet ended,
    /// held until it ends (`db/standby.rs`). They spill past a work area's
    /// bytes (`txn/followed.rs`).
    pub(crate) followed: Mutex<BTreeMap<TxId, FollowedRecords>>,
    /// Where a following database stands in the log it follows
    /// (`db/standby.rs`).
    pub(crate) following: Mutex<Following>,
    /// Held while a following database replays, or takes a checkpoint, so
    /// the two take turns.
    pub(crate) replaying: crate::threads::Turn,
    /// The tables whose engines hold versions awaiting collection
    /// (`TableStorage::uncollected`). The end of a transaction that wrote
    /// one collects it once a batch is long due. Otherwise the maintenance
    /// job's pass does (RULES.md D451, D920).
    uncollected: Mutex<BTreeSet<QualifiedName>>,
    /// Whether `uncollected` named any table when it was last changed. A
    /// transaction's end looks at this without taking its lock.
    awaiting: Alone<AtomicBool>,
    /// Whether the pass collecting `uncollected` has been asked for and has
    /// not begun. An end that leaves a table awaiting asks once (RULES.md
    /// D920).
    pass_asked: AtomicBool,
    /// When the pass was asked for, while it is. None means it is to be
    /// made at once (RULES.md D925).
    pass_since: Mutex<Option<std::time::Instant>>,
    /// Whether the pass was asked for at once and has not begun.
    pass_now: AtomicBool,
    /// Whether the pass's job was asked for since `pass_now` was set.
    pass_told: AtomicBool,
    /// The tables whose engines have maintenance due (`TableStorage::maintenance_due`).
    maintenance: Mutex<BTreeSet<QualifiedName>>,
    /// Whether `maintenance` names any table.
    noted: AtomicBool,
    /// \[EXTENSION\] The branches of transactions over ranges prepared here (`txn/branches.rs`, RULES.md D3777).
    pub(crate) branches: branches::Branches,
    /// Whether the maintenance job was asked for since it last took the
    /// tables noted, or looks again itself (RULES.md D2810).
    maintenance_asked: AtomicBool,
    /// The tables of assertions' kept totals with rows to fold
    /// (`db/assertions/fold.rs`).
    folds: Mutex<BTreeSet<QualifiedName>>,
    /// What cancels the statements of each open transaction, for a plan's
    /// scans to look at (`txn/stop.rs`).
    stops: Stops,
    /// The end of each open transaction, which waiters for its rows queue
    /// on (`txn/row_waits.rs`).
    ends: row_waits::Ends,
    /// The lock of each name a transaction defines, grants privileges on or
    /// revokes them on, a table's or a view's (`db/definitions.rs`). Once a
    /// table is published this is the table's own lock, so the two are one.
    names: Mutex<HashMap<QualifiedName, std::sync::Weak<TableLock>>>,
    /// The commits waiting for a sync of the log (`txn/group.rs`).
    group: group::Group,
}

impl Transactions {
    /// The lock of the name `name`, made if none is held.
    pub(crate) fn name_lock(&self, name: &QualifiedName) -> Arc<TableLock> {
        let mut names = lock_builtin(&self.names);
        if let Some(held) = names.get(name).and_then(std::sync::Weak::upgrade) {
            return held;
        }
        names.retain(|_, weak| weak.strong_count() > 0);
        let made = Arc::new(TableLock::default());
        names.insert(name.clone(), Arc::downgrade(&made));
        made
    }

    /// What cancels the statements of open transaction `tx`, if it is one.
    pub(crate) fn stop_of(&self, tx: TxId) -> Option<Arc<Stop>> {
        self.stops.of(tx)
    }

    /// The transactions open now, in no order, as a memory limit's grace
    /// waits for them (RULES.md D2962).
    pub(crate) fn open(&self) -> Vec<TxId> {
        self.stops.open()
    }
}

impl Default for Transactions {
    fn default() -> Self {
        Transactions {
            clock: Clock::new(FIRST_TRANSACTION),
            waits_for: Mutex::new(HashMap::new()),
            gate: Gate::default(),
            defining: AtomicBool::new(false),
            firsts: Mutex::new(BTreeMap::new()),
            logged: Alone(AtomicU64::new(0)),
            pending: Pending::default(),
            checkpointed: AtomicU64::new(0),
            capturing_at: AtomicU64::new(0),
            checkpointed_at: AtomicU64::new(0),
            builds: Mutex::new(0),
            built: Condvar::new(),
            stopped: Mutex::new(None),
            stopping: Alone(AtomicBool::new(false)),
            files_end: Arc::default(),
            unsynced: Mutex::new(None),
            held: Mutex::new(None),
            holding: Alone(AtomicBool::new(false)),
            followed: Mutex::new(BTreeMap::new()),
            following: Mutex::new(Following::default()),
            replaying: crate::threads::Turn::default(),
            uncollected: Mutex::new(BTreeSet::new()),
            awaiting: Alone(AtomicBool::new(false)),
            pass_asked: AtomicBool::new(false),
            pass_since: Mutex::new(None),
            pass_now: AtomicBool::new(false),
            pass_told: AtomicBool::new(false),
            branches: branches::Branches::default(),
            maintenance: Mutex::new(BTreeSet::new()),
            noted: AtomicBool::new(false),
            maintenance_asked: AtomicBool::new(false),
            folds: Mutex::new(BTreeSet::new()),
            stops: Stops::default(),
            ends: row_waits::Ends::default(),
            names: Mutex::new(HashMap::new()),
            group: group::Group::default(),
        }
    }
}

impl Transactions {
    /// The oldest snapshot any open transaction reads at. With none open it
    /// is the durable timestamp. No transaction reads before it.
    pub(crate) fn horizon(&self) -> Timestamp {
        self.clock.horizon()
    }

    /// Moves the clock past `highest`, the highest transaction id and the
    /// highest commit timestamp found in an image or the log, each counter
    /// past its own (RULES.md D1644), so no new transaction is given either
    /// again, and its last commit's wall time up to `wall`, so no commit is
    /// dated before it.
    pub(crate) fn advance_past(&self, highest: (TxId, Timestamp), wall: i64) {
        self.clock.advance_past(highest);
        self.clock.wall_past(wall);
    }

    /// The wall time of the last commit, kept in each checkpoint.
    pub(crate) fn last_wall(&self) -> i64 {
        self.clock.last_wall()
    }

    /// The highest transaction id given, kept in each checkpoint apart from
    /// the latest commit timestamp, for a database reopened to go on past
    /// both (`db/checkpoint.rs`, RULES.md D1644).
    pub(crate) fn highest_id(&self) -> TxId {
        self.clock.highest_id()
    }

    /// The latest commit timestamp given, or a followed log named.
    pub(crate) fn latest_commit(&self) -> Timestamp {
        self.clock.latest_commit()
    }

    /// Row changes logged since the last checkpoint taken.
    pub(crate) fn since_checkpoint(&self) -> u64 {
        self.logged.load(Ordering::Relaxed).saturating_sub(self.checkpointed.load(Ordering::Relaxed))
    }

    /// The bytes `log` holds from the last checkpoint to `to`, told by its
    /// positions (RULES.md D1137, D1231). Before the first checkpoint the
    /// first call notes `to` as the start and counts none.
    pub(crate) fn bytes_since_checkpoint(&self, log: &dyn Log, to: Lsn) -> u64 {
        let from = match self.checkpointed_at.load(Ordering::Relaxed) {
            0 => self.checkpointed_at.compare_exchange(0, to.0, Ordering::Relaxed, Ordering::Relaxed).err().unwrap_or(to.0),
            from => from,
        };
        log.bytes_between(Lsn(from), to)
    }

    /// The row changes logged so far, as a checkpoint captures what it holds
    /// through the log's position `through`. It notes `through` too. Only
    /// one checkpoint captures at a time.
    pub(crate) fn captured(&self, through: Lsn) -> u64 {
        self.capturing_at.store(through.0, Ordering::Relaxed);
        self.logged.load(Ordering::Relaxed)
    }

    /// Notes a checkpoint taken. It holds the first `logged` row changes and
    /// the position `captured` noted.
    pub(crate) fn checkpointed(&self, logged: u64) {
        self.checkpointed.fetch_max(logged, Ordering::Relaxed);
        self.checkpointed_at.fetch_max(self.capturing_at.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// How many transactions are open.
    pub(crate) fn active(&self) -> usize {
        self.clock.active()
    }
}

/// \[DESIGN\] One transaction, owned by its session. Only that session uses
/// its bookkeeping, so its lock is never contended. Other transactions see
/// only which thread its running call is on, to decide whether to wait for
/// it (`txn/locks.rs`).
pub(crate) struct Txn {
    /// Its id, which is unique and orders nothing.
    pub(crate) id: TxId,
    /// The timestamp it reads at. It sees what committed at or before it.
    /// Only its session moves it, as a statement begins.
    snapshot: AtomicU64,
    /// How it reads.
    reading: Reading,
    /// Whether its reads are checked though it reads below SERIALIZABLE,
    /// as they are while constraints are checked.
    checking: AtomicBool,
    /// Whether it waits for a lock another holds. It is its session's
    /// setting when it began (`LOCKS.WAIT`).
    pub(crate) lock_wait: LockWait,
    /// Whether its commit waits for its commit record to be synced. It is
    /// its session's LOG.COMMIT_SYNC, set as it commits
    /// (`Txn::set_sync_commit`), and true by default.
    sync_commit: AtomicBool,
    /// Whether its snapshot is still counted open.
    open: AtomicBool,
    /// What it began from. That is the coordinator, and the log its changes
    /// and its end are written to, if any (`txn/begin.rs`).
    origin: Arc<Origin>,
    /// Its bookkeeping, which only its session takes.
    state: Mutex<TxState>,
    /// The thread its running call is on, if one is. It is shared with the
    /// locks it holds.
    running: Arc<Mutex<Option<ThreadId>>>,
    /// What cancels its statements, which is its session's stop
    /// (`txn/stop.rs`).
    pub(crate) stop: Arc<Stop>,
    /// [ISO/IEC 9075-2:2023 §4.43.3] Its transaction timestamp, in
    /// microseconds of UTC, once its first change set it (`Txn::stamp`).
    stamp: OnceLock<i64>,
    /// The records it holds, once it holds one (`txn/pending.rs`).
    pending: OnceLock<Arc<pending::TxLog>>,
    /// The latest commit not yet durable it read past its snapshot
    /// (`txn/durable.rs`), 0 for none.
    depends: AtomicU64,
    /// Whether its end was told to every registry already, so its
    /// session keeps it to begin again and its drop tells none
    /// (`txn/reuse.rs`, RULES.md D3714).
    retired: bool,
}

impl Txn {
    /// Its bookkeeping.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while holding it.
    fn state(&self) -> Result<MutexGuard<'_, TxState>> {
        lock(&self.state)
    }

    /// [ISO/IEC 9075-2:2023 §4.43.3] Its transaction timestamp, in
    /// microseconds of UTC. It is set by `now` before its first change and
    /// stays the same for the rest of the transaction.
    pub(crate) fn stamp(&self, now: impl FnOnce() -> i64) -> i64 {
        *self.stamp.get_or_init(now)
    }

    /// Records `entry`, which undoes a change it made.
    pub(crate) fn log(&self, entry: UndoEntry) -> Result<()> {
        self.state()?.undo.push(entry)
    }

    /// Whether it has written a table or definitions, so its end may
    /// leave a checkpoint, a fold of kept totals or a sync of the log due.
    pub(crate) fn wrote(&self) -> bool {
        lock_builtin(&self.state).wrote
    }

    /// Marks where the statement now starting begins, so that it alone can be
    /// undone if it fails [X3.135-1986 §7.3 GR3b i]. A transaction that
    /// reads at a snapshot for each statement takes a new one if `fresh`
    /// says so. That is when its session has no cursor open, since a cursor
    /// reads at the snapshot it has.
    ///
    /// It returns whether a load is under way in the transaction (RULES.md
    /// D532). A statement that is no part of the load ends it first.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned. `Txn::check_definitions`'s
    /// errors, and a participant's, told of the new snapshot.
    pub(crate) fn begin_statement(&self, fresh: impl FnOnce() -> bool) -> Result<bool> {
        self.check_definitions()?;
        let loads = {
            let mut st = self.state()?;
            st.statement_start = st.undo.mark();
            st.statement_savepoints.clear();
            st.statement_from = None;
            st.clear_marks();
            st.spanned.iter_mut().for_each(crate::span::branches::Spanned::begin_statement);
            self.settle_places(&mut st);
            st.undo.loads()
        };
        self.renew_snapshot(fresh)?;
        Ok(loads)
    }

    /// Records the thread its running call is on, or that none runs.
    pub(crate) fn runs_on(&self, thread: Option<ThreadId>) {
        *lock_builtin(&self.running) = thread;
    }
}

/// An undo step that failed, and the table it leaves damaged, if one is known.
struct UndoFailure {
    table: Option<QualifiedName>,
    error: SqlError,
    /// Whether it was a row's change that failed, not an index entry's.
    rows: bool,
}

#[cfg(test)]
mod tests;

/// \[DESIGN\] A page written back takes the latest commit timestamp as its
/// version, so it is no older than any commit whose change it may hold
/// (`disk/pager/version.rs`, RULES.md D1642).
impl crate::disk::pager::PageClock for Transactions {
    fn page_version(&self) -> u64 {
        self.clock.latest_commit()
    }
}
