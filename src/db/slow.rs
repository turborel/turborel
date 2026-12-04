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
use crate::vector::random::Random;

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

/// \[DESIGN\] (RULES.md D2891) The spans of a sampled run whose CPU time
/// is read whole, its first ones. A query of one row works in about six,
/// so a run of a few spans reads each as it always did. Past them a span is
/// read with a chance of this over its number, so a cursor fetched row by
/// row reads the clock about this many times the logarithm of its rows,
/// not twice a row.
const SPANS_READ: u64 = 8;

/// \[DESIGN\] What a tallied run spent on the threads its work ran on
/// (RULES.md D2541, D2542). Each part of its work reads the thread's meter
/// as it begins and as it pauses. A part begun takes its readings from the
/// sums, wrapping, and a part paused adds the later ones, so no reading is
/// kept and the run's timing stays small enough to be held in its cursor
/// with no allocation. A sampled run reads the CPU clock around the spans
/// D2891 chooses, and weighs each by the inverse of its chance, so its
/// time estimates every span's without bias. A run not sampled never asks
/// for the clock.
struct Metering {
    /// What the parts before it grew the meters by, less the meters as the
    /// part working began, while one works.
    metered: Metered,
    /// The CPU time of the spans read, each weighed, if the run is sampled.
    cpu: Option<u64>,
    /// The spans begun, and the CPU clock as the one working began, if it
    /// is read.
    spans: u64,
    begun: Option<u64>,
    /// The state of the draws of the spans read past `SPANS_READ`, seeded by
    /// the run's first reading.
    draws: u64,
    /// The nanoseconds the server's requests of its parts waited for a
    /// worker (RULES.md D2543).
    worker: u64,
}

impl Metering {
    /// A run's metering, reading the CPU clock if `cpu`.
    fn new(cpu: bool) -> Metering {
        Metering { metered: Metered::default(), cpu: cpu.then_some(0), spans: 0, begun: None, draws: 0, worker: 0 }
    }

    /// A part of its work begins on this thread, of `activity`'s session.
    fn resumed(&mut self, activity: &Activity) {
        self.worker = self.worker.saturating_add(activity.take_worker_wait());
        self.metered = self.metered.wrapping_less(meter::now());
        if self.cpu.is_none() {
            return;
        }
        self.spans = self.spans.saturating_add(1);
        if !self.read_now() {
            return;
        }
        // A system that tells no CPU time counts the run as reading none.
        self.begun = meter::cpu_nanos();
        if self.begun.is_none() {
            self.cpu = None;
        }
        if self.draws == 0 {
            self.draws = self.begun.unwrap_or_default().max(1);
        }
    }

    /// Whether the span begun now reads the CPU clock: each of the first
    /// `SPANS_READ`, and later the `n`th with a chance of `SPANS_READ / n`.
    fn read_now(&mut self) -> bool {
        if self.spans <= SPANS_READ {
            return true;
        }
        let mut random = Random::new(self.draws);
        let drawn = random.below(usize::try_from(self.spans).unwrap_or(usize::MAX));
        self.draws = random.state();
        u64::try_from(drawn).unwrap_or(u64::MAX) < SPANS_READ
    }

    /// The part working paused, on the thread it began on.
    fn paused(&mut self) {
        self.metered = self.metered.wrapping_plus(meter::now());
        let (Some(total), Some(begun)) = (self.cpu, self.begun.take()) else { return };
        self.cpu = meter::cpu_nanos().map(|now| total.saturating_add(weighed(now.saturating_sub(begun), self.spans)));
    }

    /// What it spent, summed.
    fn spent(&self) -> Spent {
        let m = self.metered;
        Spent {
            cpu: self.cpu,
            bytes: (m.bytes_read, m.bytes_written),
            pool: (m.pool_hits, m.pool_misses),
            waits: [0, 0, self.worker],
            plan: 0,
        }
    }
}

/// The CPU time `nanos` of the `span`th span read, over its chance of
/// being read, so the spans read sum to an estimate of every span's.
fn weighed(nanos: u64, span: u64) -> u64 {
    if span <= SPANS_READ {
        return nanos;
    }
    let scaled = u128::from(nanos).saturating_mul(u128::from(span)).checked_div(u128::from(SPANS_READ)).unwrap_or(0);
    u64::try_from(scaled).unwrap_or(u64::MAX)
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
            let mut metering = Metering::new(activity.sampled(now, st.ran.statements.cpu_every()));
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
        self.busy = self.busy.saturating_add(since.elapsed());
        if let Some(metering) = self.metering.as_mut() {
            metering.paused();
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
            let spent = self.metering.as_ref().map(Metering::spent).unwrap_or_default();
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
            unsampled.paused();
        }
        assert_eq!(meter::cpu_reads(), before, "no read");
        assert_eq!(unsampled.spent().cpu, None);
        let mut sampled = Metering::new(true);
        sampled.resumed(&activity);
        sampled.paused();
        let asked: u64 = if cfg!(target_os = "linux") { 2 } else { 1 };
        assert_eq!(meter::cpu_reads().saturating_sub(before), asked, "a read at each end");
    }

    /// Verifies: [DESIGN] RULES.md D2891. A sampled run of many spans, as a
    /// cursor fetched row by row, reads the CPU clock at each of its first
    /// spans and then about `SPANS_READ` times the logarithm of its spans,
    /// not twice a span, and weighs a span read past them by the inverse
    /// of its chance.
    #[test]
    fn a_run_of_many_spans_reads_the_clock_a_few_times() {
        let activity = Activity::default();
        let before = meter::cpu_reads();
        let mut sampled = Metering::new(true);
        for _ in 0..SPANS_READ {
            sampled.resumed(&activity);
            sampled.paused();
        }
        let first: u64 = if cfg!(target_os = "linux") { SPANS_READ.saturating_mul(2) } else { 1 };
        assert_eq!(meter::cpu_reads().saturating_sub(before), first, "each of the first spans read");
        for _ in 0..100_000_u32 {
            sampled.resumed(&activity);
            sampled.paused();
        }
        let asked = meter::cpu_reads().saturating_sub(before);
        // About 2 x 8 x (1 + ln(100008 / 8)), 167; a span a row would be 200016.
        assert!(asked <= 320, "{asked} reads");
        assert_eq!(weighed(10, SPANS_READ), 10);
        assert_eq!(weighed(10, SPANS_READ.saturating_mul(3)), 30);
    }
}
