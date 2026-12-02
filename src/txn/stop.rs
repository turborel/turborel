//! \[DESIGN\] Cancelling a running statement (RULES.md D44). A session's
//! `Stop` is a handle any thread may hold (`Session::canceller`). Each call
//! into the session, and each fetch of its cursors, is a window. The first
//! window opened while none is takes a new generation. A cancel marks the
//! generation running then, and only it. So one that arrives as a statement
//! ends never stops the next.
//!
//! A statement looks at it as it reads each row of a table or an index
//! (`exec.rs`), or each batch of a table's (`exec/batch/stream.rs`). It
//! looks as an operator reads back each record it spilled (`exec/work.rs`),
//! and while it waits for a lock (`txn/locks.rs`). A canceled statement
//! fails there (SQLCODE -920) and is undone as any failed statement is
//! [X3.135-1986 §7.3 GR3b i]. Its transaction goes on.
//!
//! A generation may have a deadline, STATEMENT.TIMEOUT_MS after it begins
//! (`set_timeout`). Past it, the generation is canceled as by a cancel,
//! and fails saying so. The clock is read every `CLOCK_EVERY` looks as rows
//! are read, so a row costs no more than a count. It is read at every look
//! while a lock is waited for.
//!
//! It holds other things a statement reaches through its transaction,
//! wherever its rows are pulled. These are the warnings the session's
//! statements raise as they evaluate expressions (`error::Warnings`), what
//! a server takes of them for its client (`stop/served.rs`), the plan of a
//! data change EXPLAIN ANALYZE runs (`stop/changed.rs`), and the debugger
//! attached to the session (`stop/debugged.rs`).

mod activity;
mod changed;
mod debugged;
mod served;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::TxId;
use crate::catalog::QualifiedName;
use crate::error::{Code, Result, SqlError, Warnings};
use crate::hash::xxhash::Xxh3Map;
use crate::sync::{Alone, lock_builtin};

pub use activity::{
    Activity, BUCKETS, CPU_EVERY, Counted, Now, SessionCounts, Spent, Tallied, Tallies, Tally, Waiting, bucket_of, bucket_upper,
};
pub(crate) use changed::Changed;
pub(crate) use debugged::{Debugged, attached as debuggers_attached};
pub use served::{MAX_NOTES, Served};

/// The flag a session's statements look at.
#[derive(Debug)]
pub struct Stop {
    /// The windows open now.
    open: AtomicUsize,
    /// The generation of the windows open now, or of the last.
    generation: AtomicU64,
    /// The generation a cancel marked.
    cancelled: AtomicU64,
    /// The generation its deadline passed in.
    expired: AtomicU64,
    /// STATEMENT.TIMEOUT_MS, in milliseconds, for the generations that begin
    /// from now on; 0 for none.
    timeout: AtomicU64,
    /// LOCKS.TIMEOUT_MS, in milliseconds; 0 for none.
    lock_timeout: AtomicU64,
    /// The deadline of the generation running, in nanoseconds since
    /// `epoch`; 0 for none.
    deadline: AtomicU64,
    /// The looks since the clock was last read.
    looks: AtomicU64,
    /// The instant deadlines are counted from.
    epoch: Instant,
    /// The warnings the statement running raised [ISO/IEC 9075:1992
    /// §3.3.4.1].
    warnings: Warnings,
    /// What a server takes of its statements for its client.
    served: Served,
    /// \[DESIGN\] Whether its transactions leave their garbage to be
    /// collected once their reply is sent (RULES.md D450).
    collect_later: AtomicBool,
    /// \[DESIGN\] The tables its transactions wrote since its last
    /// collection, each once, which that collection collects itself
    /// (RULES.md D453).
    owed: Mutex<Vec<Arc<QualifiedName>>>,
    /// The plan of a data change EXPLAIN ANALYZE runs.
    changed: Changed,
    /// What the session does now, and what its statements did.
    activity: Activity,
    /// \[EXTENSION\] The debugger attached to the session, if one is
    /// (RULES.md D1005).
    debugged: Debugged,
    /// \[EXTENSION\] The authorization its session's statements run with
    /// now, as a member running a part of one checks it (RULES.md D1516).
    asker: Mutex<Option<crate::catalog::Authorization>>,
    /// \[EXTENSION\] The transaction of its session that last began a
    /// statement, and the timestamp it reads at, as a part sent to another
    /// member reads there (RULES.md D1512).
    reading: [AtomicU64; 2],
    /// \[EXTENSION\] The share of the executor's workers its user's
    /// statements hold, if its user has a WORKER LIMIT (RULES.md D1486).
    share: Mutex<Option<crate::threads::Share>>,
}

/// \[DESIGN\] Looks at a `Stop` as rows are read between two readings of
/// the clock. A reading costs about as much as reading a row or two, and a
/// look costs a count.
const CLOCK_EVERY: u64 = 64;

impl Default for Stop {
    fn default() -> Self {
        Stop {
            open: AtomicUsize::new(0),
            generation: AtomicU64::new(1),
            cancelled: AtomicU64::new(0),
            expired: AtomicU64::new(0),
            timeout: AtomicU64::new(0),
            lock_timeout: AtomicU64::new(0),
            deadline: AtomicU64::new(0),
            looks: AtomicU64::new(0),
            epoch: Instant::now(),
            warnings: Warnings::default(),
            served: Served::default(),
            collect_later: AtomicBool::new(false),
            owed: Mutex::default(),
            changed: Changed::default(),
            activity: Activity::default(),
            debugged: Debugged::default(),
            asker: Mutex::default(),
            reading: [AtomicU64::new(0), AtomicU64::new(0)],
            share: Mutex::default(),
        }
    }
}

/// The error of a statement canceled (SQLCODE -920).
fn cancelled() -> SqlError {
    SqlError::new(Code::Cancelled, "[DESIGN] the statement was canceled")
}

/// The error of a statement past its deadline (SQLCODE -920).
fn expired(timeout: u64) -> SqlError {
    SqlError::new(Code::Cancelled, format!("[DESIGN] the statement ran longer than STATEMENT.TIMEOUT_MS, {timeout} ms, and was canceled"))
}

impl Stop {
    /// \[EXTENSION\] (RULES.md D1516) Notes that its session's statements
    /// run with `who` from now on, as its session enters a call, a
    /// routine of another owner or leaves one.
    pub(crate) fn ask_as(&self, who: crate::catalog::Authorization) {
        *self.asker.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(who);
    }

    /// \[EXTENSION\] The authorization its session's statements run with
    /// now, if its session told it one.
    pub(crate) fn asker(&self) -> Option<crate::catalog::Authorization> {
        self.asker.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] (RULES.md D1512) Notes that `tx`, of its session,
    /// reads at `snapshot` from now on.
    pub(crate) fn reads_at(&self, tx: TxId, snapshot: crate::txn::Timestamp) {
        let [by, at] = &self.reading;
        at.store(snapshot, Ordering::Release);
        by.store(tx, Ordering::Release);
    }

    /// \[EXTENSION\] The timestamp `tx` reads at, if it is the one of its
    /// session `reads_at` noted last. Its session's statements run one at
    /// a time, so it is the one its statement running reads at.
    pub(crate) fn snapshot_of(&self, tx: TxId) -> Option<crate::txn::Timestamp> {
        let [by, at] = &self.reading;
        let snapshot = (by.load(Ordering::Acquire) == tx).then(|| at.load(Ordering::Acquire))?;
        (by.load(Ordering::Acquire) == tx).then_some(snapshot)
    }

    /// \[EXTENSION\] The debugger attached to its session, if one is
    /// (RULES.md D1005).
    pub(crate) fn debugged(&self) -> &Debugged {
        &self.debugged
    }

    /// Opens a window, which is closed when the window returned is dropped.
    pub(crate) fn window(&self) -> Window<'_> {
        if self.open.fetch_add(1, Ordering::SeqCst) == 0 {
            let timeout = self.timeout.load(Ordering::SeqCst);
            let deadline = (timeout > 0).then(|| self.now().saturating_add(timeout.saturating_mul(NANOS_PER_MILLI)));
            self.deadline.store(deadline.unwrap_or(0), Ordering::SeqCst);
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        Window(self)
    }

    /// Makes `millis`, if not 0, the deadline of each generation that
    /// begins from now on, after it begins (STATEMENT.TIMEOUT_MS).
    pub(crate) fn set_timeout(&self, millis: u64) {
        self.timeout.store(millis, Ordering::SeqCst);
    }

    /// Makes `millis`, if not 0, the longest a statement from now on waits
    /// for a lock (LOCKS.TIMEOUT_MS).
    pub(crate) fn set_lock_timeout(&self, millis: u64) {
        self.lock_timeout.store(millis, Ordering::SeqCst);
    }

    /// \[DESIGN\] Sets whether its transactions leave their garbage to be
    /// collected once their reply is sent (RULES.md D450).
    pub(crate) fn set_collect_later(&self, later: bool) {
        self.collect_later.store(later, Ordering::Relaxed);
    }

    /// \[DESIGN\] Whether its transactions' ends leave their tables noted
    /// for collection, which their session runs once its reply is sent
    /// (RULES.md D450).
    pub(crate) fn collects_later(&self) -> bool {
        self.collect_later.load(Ordering::Relaxed)
    }

    /// \[DESIGN\] Notes `tables`, written by a transaction whose garbage
    /// waits for the session's collection (RULES.md D450, D453).
    pub(crate) fn owe(&self, tables: impl Iterator<Item = Arc<QualifiedName>>) {
        let mut owed = lock_builtin(&self.owed);
        for table in tables {
            if !owed.contains(&table) {
                owed.push(table);
            }
        }
    }

    /// \[DESIGN\] The tables noted by `owe` since this was last asked.
    pub(crate) fn owed(&self) -> Vec<Arc<QualifiedName>> {
        std::mem::take(&mut *lock_builtin(&self.owed))
    }

    /// The longest a statement waits for a lock, if there is a limit.
    pub(crate) fn lock_timeout(&self) -> Option<std::time::Duration> {
        let millis = self.lock_timeout.load(Ordering::SeqCst);
        (millis > 0).then(|| std::time::Duration::from_millis(millis))
    }

    /// \[DESIGN\] What a server takes of the session's statements for its
    /// client. That is the last commit's position, the trace context and the
    /// notices (RULES.md D187, D191, D194).
    pub fn served(&self) -> &Served {
        &self.served
    }

    /// \[EXTENSION\] Sets the share of the executor's workers the session's
    /// calls from now on run within, none for no limit (RULES.md D1486).
    pub(crate) fn set_share(&self, share: Option<crate::threads::Share>) {
        *lock_builtin(&self.share) = share;
    }

    /// \[EXTENSION\] The share of the executor's workers its call runs
    /// within, if its user has one (RULES.md D1486). A run of morsels reads
    /// it once, as it starts.
    pub(crate) fn share(&self) -> Option<crate::threads::Share> {
        lock_builtin(&self.share).clone()
    }

    /// \[DESIGN\] What the session does now, and what its statements did
    /// (RULES.md D520, D521).
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// The warnings the session's statement raises as it runs, taken as it
    /// completes.
    pub(crate) fn warnings(&self) -> &Warnings {
        &self.warnings
    }

    /// \[EXTENSION\] The plan of a data change EXPLAIN ANALYZE runs
    /// (RULES.md D622).
    pub(crate) fn changed(&self) -> &Changed {
        &self.changed
    }

    /// Nanoseconds since `epoch`, never 0.
    fn now(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX).max(1)
    }

    /// The generation of the windows open now, or of the last. A reader
    /// that sees it change is in another window.
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Cancels what runs in the windows open now, if any is.
    pub fn cancel(&self) {
        // The generation is read first. If the windows close and others
        // open after, it is theirs no more, and they are not canceled.
        let generation = self.generation.load(Ordering::SeqCst);
        if self.open.load(Ordering::SeqCst) > 0 {
            self.cancelled.store(generation, Ordering::SeqCst);
        }
    }

    /// Whether what runs now was canceled, or ran past its deadline. The
    /// clock is read every `CLOCK_EVERY` looks.
    ///
    /// # Errors
    ///
    /// SQLCODE -920 if it was, or did.
    pub(crate) fn check(&self) -> Result<()> {
        let read_clock = self.looks.fetch_add(1, Ordering::Relaxed).is_multiple_of(CLOCK_EVERY);
        self.looked(read_clock)
    }

    /// As `check`, with the clock read now, as a wait for a lock looks.
    ///
    /// # Errors
    ///
    /// As `check`.
    pub(crate) fn check_now(&self) -> Result<()> {
        self.looked(true)
    }

    /// The look of `check` and `check_now`, the clock read if `read_clock`.
    fn looked(&self, read_clock: bool) -> Result<()> {
        if self.open.load(Ordering::SeqCst) == 0 {
            return Ok(());
        }
        let generation = self.generation.load(Ordering::SeqCst);
        if self.cancelled.load(Ordering::SeqCst) == generation {
            return Err(cancelled());
        }
        let deadline = self.deadline.load(Ordering::SeqCst);
        let passed = self.expired.load(Ordering::SeqCst) == generation || (read_clock && deadline > 0 && self.now() >= deadline);
        if passed {
            self.expired.store(generation, Ordering::SeqCst);
            return Err(expired(self.timeout.load(Ordering::SeqCst)));
        }
        Ok(())
    }
}

/// Nanoseconds in a millisecond.
const NANOS_PER_MILLI: u64 = 1_000_000;

/// An open window of a `Stop`.
pub(crate) struct Window<'a>(&'a Stop);

impl Drop for Window<'_> {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// \[DESIGN\] The shards a database's map of open transactions' flags is
/// split in, by transaction id, so that transactions beginning and ending
/// on many threads at once seldom take the same lock.
const STOP_SHARDS: u64 = 32;

/// One shard of `Stops`.
type StopShard = Alone<Mutex<Xxh3Map<TxId, Arc<Stop>>>>;

/// \[DESIGN\] What cancels the statements of each open transaction, for a
/// plan's scans to look at. It is kept in `STOP_SHARDS` shards by
/// transaction id, each alone on its cache lines (RULES.md D782).
pub(crate) struct Stops {
    shards: Box<[StopShard]>,
}

impl Default for Stops {
    fn default() -> Self {
        Stops { shards: (0..STOP_SHARDS).map(|_| Alone(Mutex::default())).collect() }
    }
}

impl Stops {
    /// The shard of `tx`, if there is one.
    fn shard(&self, tx: TxId) -> Option<&Mutex<Xxh3Map<TxId, Arc<Stop>>>> {
        usize::try_from(tx % STOP_SHARDS).ok().and_then(|at| self.shards.get(at)).map(|shard| &shard.0)
    }

    /// Notes `stop` as what cancels `tx`'s statements.
    pub(crate) fn insert(&self, tx: TxId, stop: Arc<Stop>) {
        stop.activity.began_transaction(tx);
        if let Some(shard) = self.shard(tx) {
            lock_builtin(shard).insert(tx, stop);
        }
    }

    /// What cancels the statements of `tx`, if it is open.
    pub(crate) fn of(&self, tx: TxId) -> Option<Arc<Stop>> {
        self.shard(tx).and_then(|shard| lock_builtin(shard).get(&tx).cloned())
    }

    /// Forgets `tx`'s, as it ends.
    pub(crate) fn remove(&self, tx: TxId) {
        let removed = self.shard(tx).and_then(|shard| lock_builtin(shard).remove(&tx));
        if let Some(stop) = removed {
            stop.activity.ended_transaction(tx);
        }
    }
}

/// `rows`, each read only while `stop`, if any, is not canceled, and
/// taken only if it was not canceled as the row was read. From a cancel
/// on, every read gives its error. The rows were cut short there, and a
/// row read as the cancel came is not taken, so none may seem to be the
/// last.
pub(crate) fn checked<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    stop: Option<Arc<Stop>>,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    counted(rows, stop, |_| 0)
}

/// \[DESIGN\] `checked`, with each item of `rows` weighed by `weigh` as
/// rows read. A row of a table or an index weighs one, and a batch weighs
/// its rows. The weights are added up as the rows are read and given to
/// the count of `stop`'s session once they are dropped (`Activity::read`).
/// So a row read costs no atomic count (RULES.md D521).
pub(crate) fn counted<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    stop: Option<Arc<Stop>>,
    weigh: fn(&T) -> u64,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    counted_scan(rows, stop, weigh, None)
}

/// \[EXTENSION\] `counted`, of a read of a table's own rows whose lock is
/// `table`'s first, if given. The weights read are added to the table's
/// rows read as they are to the session's, with the scans begun its second
/// gives, as the read ends (RULES.md D2681). A scan gives 1, and a morsel
/// of a scan split gives 0, its split counting the scan once.
pub(crate) fn counted_scan<T>(
    rows: impl Iterator<Item = Result<T>> + Send + 'static,
    stop: Option<Arc<Stop>>,
    weigh: fn(&T) -> u64,
    table: Option<(Arc<super::TableLock>, u64)>,
) -> impl Iterator<Item = Result<T>> + Send + 'static
where
    T: Send + 'static,
{
    Checked { rows, stop, weigh, read: 0, cut: None, table }
}

/// The rows of `counted`.
struct Checked<I, T> {
    /// The rows.
    rows: I,
    /// What cancels them, if anything.
    stop: Option<Arc<Stop>>,
    /// How many rows each item counts as.
    weigh: fn(&T) -> u64,
    /// Their weights, not yet given to the count.
    read: u64,
    /// The error that cut them short, if one did.
    cut: Option<SqlError>,
    /// The lock of the table whose own rows they are, if they are, and the
    /// scans begun not yet given to its counts.
    table: Option<(Arc<super::TableLock>, u64)>,
}

impl<I: Iterator<Item = Result<T>>, T> Iterator for Checked<I, T> {
    type Item = Result<T>;

    fn next(&mut self) -> Option<Result<T>> {
        if let Some(e) = &self.cut {
            return Some(Err(e.clone()));
        }
        let looked = |flag: &Option<Arc<Stop>>| flag.as_deref().map_or(Ok(()), Stop::check);
        let read = looked(&self.stop).and_then(|()| {
            let row = self.rows.next();
            looked(&self.stop).map(|()| row)
        });
        match read {
            Ok(row) => {
                match &row {
                    Some(Ok(row)) => self.read = self.read.saturating_add((self.weigh)(row)),
                    Some(Err(_)) => {}
                    // The last read is counted now, not once the rows are
                    // dropped, which may be after their statement ends.
                    None => self.flush(),
                }
                row
            }
            Err(e) => {
                self.cut = Some(e.clone());
                Some(Err(e))
            }
        }
    }
}

impl<I, T> Checked<I, T> {
    /// Gives the weights read to the count.
    fn flush(&mut self) {
        let read = std::mem::take(&mut self.read);
        if let Some((lock, scans)) = self.table.as_mut() {
            lock.activity.scanned(std::mem::take(scans), read);
        }
        if let Some(stop) = self.stop.as_deref().filter(|_| read > 0) {
            stop.activity.read(read);
        }
    }
}

impl<I, T> Drop for Checked<I, T> {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code of the error `stop` gives now, if any.
    fn code(stop: &Stop) -> Option<Code> {
        stop.check().err().map(|e| e.code)
    }

    /// Verifies: [DESIGN] RULES.md D44. A cancel stops what runs in the
    /// windows open as it is made, until they close; one made while none
    /// is open stops nothing; the next window runs on; windows open at once
    /// are canceled together.
    #[test]
    fn a_cancel_stops_only_what_runs_as_it_is_made() {
        let stop = Stop::default();
        stop.cancel();
        let first = stop.window();
        assert_eq!(code(&stop), None, "a cancel with nothing running");
        let second = stop.window();
        stop.cancel();
        assert_eq!(code(&stop), Some(Code::Cancelled));
        drop(second);
        assert_eq!(code(&stop), Some(Code::Cancelled), "the other window still runs");
        drop(first);
        assert_eq!(code(&stop), None, "none runs");
        let _next = stop.window();
        assert_eq!(code(&stop), None, "the next statement runs on");
    }

    /// Verifies: [DESIGN] RULES.md D44. Rows read under a cancel end with
    /// its error, and every read after is it too; with no stop, every row
    /// is read.
    #[test]
    fn rows_end_at_a_cancel() {
        let stop = Arc::new(Stop::default());
        let _window = stop.window();
        let mut rows = checked((1_i32..=3_i32).map(Ok::<i32, SqlError>), Some(Arc::clone(&stop)));
        assert_eq!(rows.next().map(Result::ok), Some(Some(1_i32)));
        stop.cancel();
        assert_eq!(rows.next().map(|r| r.err().map(|e| e.code)), Some(Some(Code::Cancelled)));
        assert_eq!(rows.next().map(|r| r.err().map(|e| e.code)), Some(Some(Code::Cancelled)), "cut short, never ended");
        assert_eq!(checked((1_i32..=3_i32).map(Ok::<i32, SqlError>), None).count(), 3);
    }
}
