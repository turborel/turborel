//! \[DESIGN\] A statement's work, timed (RULES.md D40, D520, D521). One
//! timing serves both what is told of a slow statement and the statement's
//! tally. A statement's work is its call. A cursor's is its opening and
//! every fetch, not the time between, which is its client's.
//!
//! A statement whose work took DIAGNOSTICS.SLOW_STATEMENT_MS or longer
//! becomes an `Event::SlowStatement`, with its text and who ran it. It has
//! no text while anything of the database is encrypted, its files, a table
//! or its spill areas, so no value meant for an encrypted table reaches a
//! log in the clear (RULES.md D56, D48, D1043). It carries the trace
//! context of the client's request running it, if the client gave one
//! (RULES.md D191).
//!
//! While STATEMENTS.KEPT is not 0, its run is tallied in its session's
//! tallies as it ends (`txn/stop/activity/tallies.rs`). The tally holds its
//! time, its rows, and what its session's counts of rows read and bytes
//! spilled and of its waits grew by. It holds too what the meters of the
//! threads its work ran on grew by while it worked, of bytes and of the
//! pool's pages (`threads/meter.rs`), the CPU time those threads ran, if
//! it reads the CPU clock, and the wait for a worker a server told before
//! each part of its work (RULES.md D2540 to D2543). Whatever the settings,
//! the session's activity notes its text and when it began
//! (`Activity::began`). Nothing is timed while the setting is 0 and
//! STATEMENTS.KEPT is too.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Database, Session, State};
use crate::diagnostics::Event;
use crate::settings::SLOW_STATEMENT_MS;
use crate::system::Text;
use crate::threads::meter::{self, Metered};
use crate::txn::{Activity, Spent, Stop, Tallied};

/// What is told of a statement once it is slow.
struct Slow<T> {
    /// Its text, unless it is not to be told.
    text: Option<T>,
    user: String,
    /// The trace context of the request it runs for.
    trace: Option<String>,
    after: Duration,
}

/// A statement's work, timed, held in its call or its cursor. What is told
/// of it once slow is boxed apart, as that is seldom asked for.
pub(super) struct Timed<T> {
    slow: Option<Box<Slow<T>>>,
    tallied: Option<Tallied>,
    /// Since when it works, if it does now.
    since: Option<Instant>,
    /// Its work before that.
    busy: Duration,
    /// The rows it gave, of a cursor, or changed.
    rows: u64,
    /// What it spent on its threads, of a run tallied.
    metering: Option<Metering>,
}

/// \[DESIGN\] (RULES.md D2901) The spans of a sampled run's work that read
/// the CPU clock, the first three. A query of one row by its key has
/// about three, the six reads D2542 prices, so it reads each, and a cursor
/// fetched row by row reads no more than it, however many rows it gives.
const CPU_SPANS: u32 = 3;

/// \[DESIGN\] What a tallied run spent on the threads its work ran on
/// (RULES.md D2541, D2542). Each part of its work reads the thread's meter,
/// and its CPU clock if the run is sampled and the part is one of its first
/// `CPU_SPANS`, as it begins and as it pauses. The CPU of the parts after
/// is scaled from those read by their time (RULES.md D2901).
/// A part begun takes its readings from the sums, wrapping, and a part
/// paused adds the later ones, so no reading is kept and the run's timing
/// stays small enough to be held in its cursor with no allocation. A run
/// not sampled never asks for the clock.
struct Metering {
    /// What the parts before it grew the meters by, less the meters as the
    /// part working began, while one works.
    metered: Metered,
    /// The CPU time likewise, if the run is sampled.
    cpu: Option<u64>,
    /// The parts left that read the CPU clock, and whether the one working
    /// does.
    spans: (u32, bool),
    /// The time of the parts that read the CPU clock.
    read: Duration,
    /// The nanoseconds the server's requests of its parts waited for a
    /// worker (RULES.md D2543).
    worker: u64,
}

impl Metering {
    /// A run's metering, reading the CPU clock if `cpu`.
    fn new(cpu: bool) -> Metering {
        Metering { metered: Metered::default(), cpu: cpu.then_some(0), spans: (CPU_SPANS, false), read: Duration::ZERO, worker: 0 }
    }

    /// A part of its work begins on this thread, of `activity`'s session.
    fn resumed(&mut self, activity: &Activity) {
        self.worker = self.worker.saturating_add(activity.take_worker_wait());
        self.metered = self.metered.wrapping_less(meter::now());
        let reads = self.cpu.is_some() && self.spans.0 > 0;
        self.spans = (self.spans.0.saturating_sub(u32::from(reads)), reads);
        if reads {
            // A system that tells no CPU time counts the run as reading none.
            self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|now| c.wrapping_sub(now)));
        }
    }

    /// The part working paused, on the thread it began on, after `took`.
    fn paused(&mut self, took: Duration) {
        self.metered = self.metered.wrapping_plus(meter::now());
        let read = std::mem::take(&mut self.spans.1);
        if read {
            // [DESIGN] The span's time less what one read of the clock costs, which it counted beside its work (RULES.md D4220).
            let cost = meter::cpu_read_cost();
            self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|now| c.wrapping_add(now).wrapping_sub(cost)));
            self.read = self.read.saturating_add(took);
        }
    }

    /// What it spent, summed, of work that took `busy` in all.
    fn spent(&self, busy: Duration) -> Spent {
        let m = self.metered;
        Spent {
            cpu: self.cpu.map(|cpu| scaled(cpu.cast_signed(), self.read, busy)),
            bytes: (m.bytes_read, m.bytes_written),
            pool: (m.pool_hits, m.pool_misses),
            waits: [0, 0, self.worker],
            plan: 0,
        }
    }
}

/// The CPU time `cpu` of parts of a run's work that took `read`, scaled to
/// all its parts, which took `busy` (RULES.md D2901). It is `cpu` itself if
/// every part was read, or none took any time. It is below 0 when the reads
/// of the clock it left out cost more than the clock counted of the parts,
/// as it counts a short part's time whole or not at all (RULES.md D4220).
fn scaled(cpu: i64, read: Duration, busy: Duration) -> i64 {
    if read.is_zero() || busy <= read {
        return cpu;
    }
    let busy = i128::try_from(busy.as_nanos()).unwrap_or(i128::MAX);
    let read = i128::try_from(read.as_nanos()).unwrap_or(i128::MAX);
    let scaled = i128::from(cpu).saturating_mul(busy).checked_div(read).unwrap_or(0);
    i64::try_from(scaled).unwrap_or(if scaled < 0 { i64::MIN } else { i64::MAX })
}

impl Session {
    /// \[EXTENSION\] Tells the session that the request it runs next waited
    /// `waited` for a worker before it ran, as a server's waits for one of
    /// SERVER.WORKERS. The statement whose work begins next, or the cursor
    /// whose fetch does, counts it as its wait for a worker, and a wait
    /// told before and not taken so is replaced (RULES.md D2543).
    pub fn waited_for_worker(&self, waited: Duration) {
        self.stop.activity().worker_waited(u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX));
    }

    /// The work of `statement`, whose text `text` gives, timed from now if
    /// `st`'s DIAGNOSTICS.SLOW_STATEMENT_MS or STATEMENTS.KEPT asks for it.
    /// The text and the trace context are taken only for the first, so a
    /// statement not timed copies neither. The session's activity notes it
    /// begun either way.
    pub(super) fn timed<T: AsRef<str>>(&self, st: &State, text: impl FnOnce() -> T, statement: &Arc<Text>) -> Option<Timed<T>> {
        let began = self.now.get().utc;
        let activity = self.stop.activity();
        // [EXTENSION] Its counts are summed with the database's from its first statement on (RULES.md D1487).
        self.db.list_counts(activity.counted());
        let kept = st.ran.statements.kept();
        let user = self.auth.borrow();
        let tallied = (kept > 0).then(|| {
            let (tallies, first) = activity.tallies();
            if first {
                st.ran.statements.list(tallies);
            }
            Tallied::of(activity, statement, (&user, kept), began)
        });
        activity.began(statement, began);
        let slow = slow(st, text, (&user, &self.stop)).map(Box::new);
        let now = Instant::now();
        let metering = tallied.as_ref().map(|_| {
            let mut metering = Metering::new(activity.sampled(now, st.ran.statements.cpu_sampling()));
            metering.resumed(activity);
            metering
        });
        (slow.is_some() || tallied.is_some()).then(|| Timed { slow, tallied, since: Some(now), busy: Duration::ZERO, rows: 0, metering })
    }
}

/// What is told of the statement whose text `text` gives, run by `user`
/// for a request of the trace context `stop` holds, if it is slow, if
/// `st`'s DIAGNOSTICS.SLOW_STATEMENT_MS asks for it.
fn slow<T>(st: &State, text: impl FnOnce() -> T, (user, stop): (&str, &Stop)) -> Option<Slow<T>> {
    let millis = u64::try_from(st.settings.integer(SLOW_STATEMENT_MS)).ok().filter(|&m| m > 0)?;
    let text = (!st.work.hidden()).then(text);
    Some(Slow { text, user: user.to_owned(), trace: stop.served().trace(), after: Duration::from_millis(millis) })
}

impl<T: AsRef<str>> Timed<T> {
    /// Its work resumed, on this thread, for `activity`'s session.
    /// A part resumed while one works is the same part.
    pub(super) fn resumed(&mut self, activity: &Activity) {
        if self.since.is_some() {
            return;
        }
        if let Some(metering) = self.metering.as_mut() {
            metering.resumed(activity);
        }
        self.since = Some(Instant::now());
    }

    /// Its work paused, until resumed.
    pub(super) fn paused(&mut self) {
        let Some(since) = self.since.take() else { return };
        let took = since.elapsed();
        self.busy = self.busy.saturating_add(took);
        if let Some(metering) = self.metering.as_mut() {
            metering.paused(took);
        }
    }

    /// It gave or changed `rows` more rows.
    pub(super) fn rows(&mut self, rows: u64) {
        self.rows = self.rows.saturating_add(rows);
    }

    /// Its work done. It is tallied in `stop`'s session's tallies, and told
    /// to `db`'s diagnostics if it took long enough.
    pub(super) fn done(mut self, db: &Database, stop: &Stop) {
        self.paused();
        stop.activity().sample_ended();
        if let Some(tallied) = self.tallied.take() {
            let spent = self.metering.as_ref().map(|m| m.spent(self.busy)).unwrap_or_default();
            tallied.done(stop.activity(), (u64::try_from(self.busy.as_micros()).unwrap_or(u64::MAX), self.rows), spent);
        }
        let Some(slow) = self.slow.take().filter(|s| self.busy >= s.after) else { return };
        let millis = u64::try_from(self.busy.as_millis()).unwrap_or(u64::MAX);
        let statement = slow.text.as_ref().map(|t| t.as_ref().to_owned());
        db.emit(&Event::SlowStatement { user: slow.user, millis, statement, trace: slow.trace });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2542, D2546. A run not sampled never
    /// asks for the CPU clock, over all the parts of its work begun and
    /// paused, and a sampled one asks as each begins and pauses.
    #[test]
    fn a_run_not_sampled_reads_no_clock() {
        let activity = Activity::default();
        let before = meter::cpu_reads();
        let mut unsampled = Metering::new(false);
        for _ in 0..3_u8 {
            unsampled.resumed(&activity);
            unsampled.paused(Duration::ZERO);
        }
        assert_eq!(meter::cpu_reads(), before, "no read");
        assert_eq!(unsampled.spent(Duration::ZERO).cpu, None);
        let mut sampled = Metering::new(true);
        sampled.resumed(&activity);
        sampled.paused(Duration::ZERO);
        let asked: u64 = if cfg!(target_os = "linux") { 2 } else { 1 };
        assert_eq!(meter::cpu_reads().saturating_sub(before), asked, "a read at each end");
    }

    /// Verifies: [DESIGN] RULES.md D2901, D2542. A sampled run of ten parts,
    /// a cursor fetched ten times, reads the CPU clock at each end of its
    /// first `CPU_SPANS` parts alone, and a run of fewer reads each.
    /// Regression test (R-TEST-7). A sampled cursor read the clock at each
    /// end of every fetch, so one fetched row by row read it twice a row.
    #[test]
    fn a_sampled_run_reads_the_clock_in_its_first_parts_alone() {
        let activity = Activity::default();
        let reads_of = |parts: u32| {
            let before = meter::cpu_reads();
            let mut sampled = Metering::new(true);
            for _ in 0..parts {
                sampled.resumed(&activity);
                sampled.paused(Duration::from_micros(10));
            }
            (meter::cpu_reads().saturating_sub(before), sampled.read)
        };
        // Elsewhere the clock tells nothing at its first read, and the run
        // reads it no more.
        let linux = cfg!(target_os = "linux");
        let (ten, read) = reads_of(10);
        let first: u64 = CPU_SPANS.into();
        assert_eq!(ten, if linux { first.saturating_mul(2) } else { 1 }, "the first parts' ends alone");
        let spans = if linux { CPU_SPANS } else { 1 };
        assert_eq!(read, Duration::from_micros(10).saturating_mul(spans), "their time kept");
        assert_eq!(reads_of(2).0, if linux { 4 } else { 1 }, "each part of a short run");
    }

    /// Verifies: [DESIGN] RULES.md D2901. The CPU read of a run's first
    /// parts is scaled to all its parts by their time, and is itself when
    /// every part was read or none took any time.
    #[test]
    fn the_cpu_of_parts_not_read_is_scaled_by_their_time() {
        let ms = Duration::from_millis;
        assert_eq!(scaled(300, ms(3), ms(9)), 900, "three times the time");
        assert_eq!(scaled(300, ms(3), ms(3)), 300, "every part read");
        assert_eq!(scaled(300, Duration::ZERO, ms(3)), 300, "no time read");
        assert_eq!(scaled(i64::MAX, ms(1), ms(2)), i64::MAX, "held at the most");
        assert_eq!(scaled(-300, ms(3), ms(9)), -900, "below 0 likewise");
        assert_eq!(scaled(i64::MIN, ms(1), ms(2)), i64::MIN, "held at the least");
    }

    /// Verifies: [DESIGN] RULES.md D4220. Of a clock each read of which
    /// costs 4,000 nanoseconds, so it moves by that from what each read
    /// takes, a sampled run's part of 25,000 nanoseconds of work counts
    /// 25,000 and not the 29,000 between its reads. Parts of no work count
    /// 0, and two parts count their work summed.
    /// Regression test (R-TEST-7). Each part counted a read's cost beside
    /// its work, so a call read counted more than one not read ran, and
    /// CPU_MICROS scaled that to every call.
    #[test]
    fn a_span_leaves_out_what_its_reads_of_the_clock_cost() {
        let activity = Activity::default();
        let ran = |work: &[u64]| {
            meter::fake_cpu(Some((1_000_000, 4_000)));
            let mut sampled = Metering::new(true);
            for &w in work {
                sampled.resumed(&activity);
                meter::fake_work(w);
                sampled.paused(Duration::from_micros(10));
            }
            meter::fake_cpu(None);
            sampled.spent(Duration::from_micros(10).saturating_mul(u32::try_from(work.len()).unwrap())).cpu
        };
        assert_eq!(ran(&[25_000]), Some(25_000), "the work alone");
        assert_eq!(ran(&[0, 0, 0]), Some(0), "no work");
        assert_eq!(ran(&[25_000, 1_000]), Some(26_000), "two parts");
    }
}
