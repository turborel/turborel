//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.STATEMENT_STATISTICS
//! (RULES.md D521) shows the statements run since the database was opened,
//! by normalized text (`statements/text.rs`) and user. A row gives the
//! calls, their time, the most one took, the rows, the rows read, the bytes
//! spilled, and the last run. It gives too their CPU time and the calls
//! that read it, the bytes read and written, the pool's hits and misses,
//! the waits for locks, I/O and a worker, the plan identifier of the last
//! run that noted one, and when the tallies began (RULES.md D2540, D2550).
//! INFORMATION_SCHEMA.STATEMENT_LATENCY gives each statement's calls by the
//! bucket of their latency (`statements/latency.rs`, RULES.md D2544).
//!
//! Each session tallies its own (`txn/stop/activity/tallies.rs`), so a
//! statement's end takes no lock another session takes. The database
//! lists each session's tallies once it first tallies. It keeps those of
//! sessions ended, merged, until the table is read. STATEMENTS.KEPT bounds
//! each session's tallies and the merged ones. Past the bound a new
//! statement takes the place of the one called least. 0 keeps none, and
//! setting it to 0 forgets every tally, which is how they are reset.
//! The tallies are held in memory alone. They began as the database was
//! opened, and begin again as they are reset and as STATEMENTS.KEPT leaves
//! 0, each by the database's clock (`Statements::since`, RULES.md D2550).
//! Opened again in place, the database keeps them and when they began.
//! Opened again after a close, or by a server started again, it begins
//! them anew.
//!
//! The database's owner, and a user granted the role MONITOR the owner
//! created (`Seen::may_monitor`, RULES.md D520), see every text. Any other
//! user sees each row, but the texts of others' statements as the null
//! value, as VIEWS hides the definitions of others' views.

mod latency;
mod plans;
mod text;

pub(super) use latency::StatementLatency;
pub(super) use plans::StatementPlans;
pub use plans::{Listed as ListedPlan, PLAN_LENGTH, Plans};
pub use text::Text;

use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use super::sizes::maybe;
use super::{Seen, SystemTable, counted, cut_at, identifier, text, text_column};
use crate::catalog::ColumnDesc;
use crate::clock::{Clock, SystemClock};
use crate::error::Result;
use crate::hash::xxhash::Xxh3Set;
use crate::settings::{Configurable, Definition, Effect, Kind, SeenBy, Settings};
use crate::storage::Row;
use crate::sync::{lock_builtin, read_builtin, write_builtin};
use crate::txn::{CPU_EVERY, Tallies, Tally};
use crate::value::datetime::{Moment, utc_of_unix};
use crate::value::{DataType, Datetime, Decimal, Value};

/// \[DESIGN\] The setting that bounds the tallies, and its group, under
/// which it is declared.
pub const KEPT: &str = "STATEMENTS.KEPT";
/// See [`KEPT`].
pub const GROUP: &str = "STATEMENTS";
/// \[DESIGN\] The default of STATEMENTS.KEPT.
pub const DEFAULT_KEPT: usize = 1_000;
/// \[DESIGN\] The longest text shown, cut there.
pub const TEXT_LENGTH: u32 = 4_096;
/// The digits of the seconds' fraction of LAST_RUN.
const PRECISION: u8 = 6;
/// The hexadecimal digits of a statement's key, its STATEMENT_ID, and of a
/// plan identifier, its PLAN_ID.
pub const KEY_DIGITS: u32 = 16;
/// Nanoseconds in a microsecond, as times kept in nanoseconds are shown.
const NANOS_PER_MICRO: u64 = 1_000;

/// The database's statement tallies: those of its sessions, and those of
/// sessions ended, and when they began.
pub struct Statements {
    kept: AtomicUsize,
    live: Mutex<Vec<Arc<Mutex<Tallies>>>>,
    ended: Mutex<Tallies>,
    /// When the tallies began, in microseconds from 1970.
    since: AtomicI64,
    /// The database's clock, which `since` is read by.
    clock: RwLock<Arc<dyn Clock>>,
    /// The nanoseconds a session reads the CPU clock in once, on average
    /// (`txn::CPU_EVERY`, RULES.md D2542).
    cpu_every: AtomicU64,
    /// The mean of the countdown to a read of the CPU clock the last
    /// session to learn its rate drew, which a new session draws its first
    /// from, 0 before any (RULES.md D2892).
    cpu_learnt: AtomicU64,
    /// \[EXTENSION\] The plans its statements noted (RULES.md D3573).
    plans: Plans,
}

impl std::fmt::Debug for Statements {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Statements").field("kept", &self.kept).field("since", &self.since).finish_non_exhaustive()
    }
}

impl Default for Statements {
    fn default() -> Self {
        Statements {
            kept: AtomicUsize::new(DEFAULT_KEPT),
            live: Mutex::default(),
            ended: Mutex::default(),
            since: AtomicI64::new(SystemClock.now()),
            clock: RwLock::new(Arc::new(SystemClock)),
            cpu_every: AtomicU64::new(u64::try_from(CPU_EVERY.as_nanos()).unwrap_or(u64::MAX)),
            cpu_learnt: AtomicU64::new(0),
            plans: Plans::default(),
        }
    }
}

impl Statements {
    /// \[EXTENSION\] When the tallies began, in microseconds from 1970
    /// (RULES.md D2550).
    pub fn since(&self) -> i64 {
        self.since.load(Ordering::Relaxed)
    }

    /// The time a session reads the CPU clock in once, on average, and the
    /// countdown's mean its sessions learnt (RULES.md D2546, D2892).
    pub(crate) fn cpu_sampling(&self) -> (Duration, &AtomicU64) {
        (Duration::from_nanos(self.cpu_every.load(Ordering::Relaxed)), &self.cpu_learnt)
    }

    /// \[DESIGN\] Sessions read the CPU clock once in each `every` from
    /// now, for a test that needs many reads in a short run.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn set_cpu_every(&self, every: Duration) {
        self.cpu_every.store(u64::try_from(every.as_nanos()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// The tallies begin now, by the database's clock.
    fn begin(&self) {
        let now = read_builtin(&self.clock).now();
        self.since.store(now, Ordering::Relaxed);
    }

    /// \[DESIGN\] `clock` is the database's from now. A host gives its clock
    /// before the database does work, so the tallies begin by it now.
    pub(crate) fn clocked(&self, clock: Arc<dyn Clock>) {
        *write_builtin(&self.clock) = clock;
        self.begin();
    }

    /// How many tallies each session and the merged keep, 0 for none.
    pub fn kept(&self) -> usize {
        self.kept.load(Ordering::Relaxed)
    }

    /// Lists `tallies`, a session's, to be read with the others.
    pub fn list(&self, tallies: &Arc<Mutex<Tallies>>) {
        let mut live = lock_builtin(&self.live);
        self.retire(&mut live);
        live.push(Arc::clone(tallies));
    }

    /// Merges the tallies of sessions ended, held by `live` alone, into
    /// those kept of ended sessions.
    fn retire(&self, live: &mut Vec<Arc<Mutex<Tallies>>>) {
        let kept = self.kept();
        let mut ended = lock_builtin(&self.ended);
        live.retain(|t| {
            let gone = Arc::strong_count(t) == 1;
            if gone {
                ended.merge(&lock_builtin(t), kept);
            }
            !gone
        });
    }

    /// Every tally, merged.
    pub fn all(&self) -> Tallies {
        let kept = self.kept();
        let mut live = lock_builtin(&self.live);
        self.retire(&mut live);
        let mut all = Tallies::default();
        all.merge(&lock_builtin(&self.ended), kept);
        for tallies in live.iter() {
            all.merge(&lock_builtin(tallies), kept);
        }
        all
    }

    /// \[EXTENSION\] The plans its statements noted (RULES.md D3573).
    pub fn plans(&self) -> &Plans {
        &self.plans
    }

    /// \[EXTENSION\] Lists the plan `id`, as `make` makes its user and text,
    /// unless it is listed, while tallies are kept, listed now by the
    /// database's clock (RULES.md D3573).
    pub(crate) fn list_plan(&self, id: u64, make: impl FnOnce() -> (Option<Arc<str>>, String)) {
        let bound = self.kept();
        // Its text is made outside the lock, and only if it is not listed,
        // as making it may plan the statement again.
        if bound == 0 || self.plans.holds(id) {
            return;
        }
        let (user, text) = make();
        let listed = ListedPlan { user, text, at: utc_of_unix(read_builtin(&self.clock).now()) };
        // Past the bound, the plans no tally holds are found, outside the
        // plans' lock, to be forgotten first (RULES.md D3578).
        let held = self.plans.full(bound).then(|| self.held_plans());
        self.plans.list(id, (bound, held.as_ref()), || listed);
    }

    /// \[EXTENSION\] The plans a tally holds now, of a live session or of
    /// those ended (RULES.md D3578).
    fn held_plans(&self) -> Xxh3Set<u64> {
        let live = lock_builtin(&self.live);
        let mut held: Xxh3Set<u64> = lock_builtin(&self.ended).plans().collect();
        for tallies in live.iter() {
            held.extend(lock_builtin(tallies).plans());
        }
        held
    }

    /// Forgets every tally, and every plan listed.
    fn clear(&self) {
        self.plans.clear();
        lock_builtin(&self.ended).clear();
        for tallies in lock_builtin(&self.live).iter() {
            lock_builtin(tallies).clear();
        }
    }
}

impl Configurable for Statements {
    fn settings(&self) -> Vec<Definition> {
        vec![Definition {
            name: KEPT.to_owned(),
            kind: Kind::Integer { min: 0, max: i128::from(u32::MAX) },
            default: Value::Exact(Decimal::new(i128::try_from(DEFAULT_KEPT).unwrap_or(i128::MAX), 0)),
            per_session: false,
            node: false,
            effect: Effect::Statement,
            doc: "The most statements, by normalized text and user, INFORMATION_SCHEMA.STATEMENT_STATISTICS keeps, each session's and those of sessions ended alike, past which a new one takes the place of the one called least; 0 keeps none, and setting it to 0 forgets them all, their COUNTING_SINCE beginning again as it is set to 0 and back.".to_owned(),
            seen_by: SeenBy::Everyone,
        }]
    }

    fn configure(&self, settings: &Settings) {
        let Some(key) = settings.key(KEPT) else { return };
        let kept = settings.count(key);
        // This is told after every change of any setting. Only a change of
        // this one to 0 forgets the tallies, and only one from 0 or to it
        // begins them again (RULES.md D2550).
        let before = self.kept.swap(kept, Ordering::Relaxed);
        if kept == 0 && before != 0 {
            self.clear();
        }
        if (kept == 0) != (before == 0) {
            self.begin();
        }
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.STATEMENT_STATISTICS.
pub(super) struct StatementStatistics;

/// The value of a time, a timestamp's instant `utc`.
pub(crate) fn time(utc: i64) -> Value {
    Value::Datetime(Datetime { moment: Moment::Timestamp, utc, zone: 0, zoned: true, precision: PRECISION })
}

/// A column of a time, named `name`, which may be null.
pub(crate) fn time_column(name: &str) -> ColumnDesc {
    ColumnDesc { data_type: DataType::Timestamp { precision: u32::from(PRECISION), zoned: true }, ..identifier(name, false) }
}

/// The value of a time `unix` microseconds from 1970.
pub(crate) fn unix_time(unix: i64) -> Value {
    time(utc_of_unix(unix))
}

/// A key or identifier, as its hexadecimal digits.
pub(super) fn hex_key(key: u64) -> Value {
    text(&key_digits(key))
}

/// \[EXTENSION\] A statement's key or a plan's identifier as the views show
/// it, its `KEY_DIGITS` hexadecimal digits, so STATEMENT_PROGRESS shows a
/// plan as STATEMENT_STATISTICS does (RULES.md D2641).
pub fn key_digits(key: u64) -> String {
    format!("{key:016x}")
}

/// Nanoseconds `n` as whole microseconds.
fn micros(n: u64) -> u64 {
    n.checked_div(NANOS_PER_MICRO).unwrap_or_default()
}

/// \[DESIGN\] The microseconds of CPU the calls of `t` ran, estimated from
/// `cpu` nanoseconds of the calls that read the clock, scaled by its calls
/// over those (RULES.md D2547). The calls read leave out what their reads
/// cost, so their sum may be below 0 of a few short calls, and it is shown
/// as 0 then (RULES.md D4220).
fn estimated(cpu: i64, t: &Tally) -> u64 {
    let scaled = i128::from(cpu).saturating_mul(i128::from(t.calls)).checked_div(i128::from(t.cpu_calls)).unwrap_or(0);
    micros(u64::try_from(scaled.max(0)).unwrap_or(u64::MAX))
}

/// The row of `t`, its text shown if `shown`, the tallies begun at `since`.
/// A tally past what a column of counts holds is the null value (`maybe`,
/// RULES.md D1165).
fn row(t: &Tally, shown: bool, since: i64) -> Row {
    let mean = t.micros.checked_div(t.calls).unwrap_or(0);
    let mut row = vec![text(&t.user), hex_key(t.text.key()), if shown { cut_at(t.text.normalized(), TEXT_LENGTH) } else { Value::Null }];
    row.extend([t.calls, t.micros, mean, t.most, t.rows, t.read, t.spilled].map(|n| maybe(Some(n))));
    row.push(time(t.last));
    let s = &t.spent;
    let [lock, io, worker] = s.waits;
    row.extend([maybe(s.cpu.map(|cpu| estimated(cpu, t))), maybe(Some(t.cpu_calls))]);
    row.extend([s.bytes.0, s.bytes.1, s.pool.0, s.pool.1, micros(lock), micros(io), micros(worker)].map(|n| maybe(Some(n))));
    row.extend([if s.plan == 0 { Value::Null } else { hex_key(s.plan) }, unix_time(since)]);
    row
}

/// \[EXTENSION\] The columns STATEMENT_STATISTICS has past LAST_RUN, of
/// what the calls spent (RULES.md D2540).
const SPENT: [&str; 9] = [
    "CPU_MICROS",
    "CPU_CALLS",
    "BYTES_READ",
    "BYTES_WRITTEN",
    "POOL_HITS",
    "POOL_MISSES",
    "LOCK_WAIT_MICROS",
    "IO_WAIT_MICROS",
    "WORKER_WAIT_MICROS",
];

impl SystemTable for StatementStatistics {
    fn name(&self) -> &'static str {
        "STATEMENT_STATISTICS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns = vec![
            identifier("USER_NAME", true),
            text_column(("STATEMENT_ID", KEY_DIGITS), true),
            text_column(("STATEMENT_TEXT", TEXT_LENGTH), false),
        ];
        let counts = ["CALLS", "TOTAL_MICROS", "MEAN_MICROS", "MAX_MICROS", "ROW_COUNT", "ROWS_READ", "BYTES_SPILLED"];
        columns.extend(counts.into_iter().map(|n| counted(n, false)));
        columns.push(time_column("LAST_RUN"));
        columns.extend(SPENT.map(|n| counted(n, false)));
        columns.push(text_column(("PLAN_ID", KEY_DIGITS), false));
        columns.push(time_column("COUNTING_SINCE"));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let statements = &seen.state.ran.statements;
        let (all, since) = (statements.all(), statements.since());
        let every = seen.may_monitor();
        let mut rows: Vec<(u64, &str, Row)> =
            all.iter().map(|t| (t.text.key(), &*t.user, row(t, every || &*t.user == seen.auth, since))).collect();
        rows.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        Ok(rows.into_iter().map(|(_, _, r)| r).collect())
    }
}

#[cfg(test)]
mod tests;
