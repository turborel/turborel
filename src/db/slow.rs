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

/// \[DESIGN\] What a tallied run spent on the threads its work ran on
/// (RULES.md D2541, D2542). Each part of its work reads the thread's meter,
/// and its CPU clock if the run is sampled, as it begins and as it pauses.
/// A part begun takes its readings from the sums, wrapping, and a part
/// paused adds the later ones, so no reading is kept and the run's timing
/// stays small enough to be held in its cursor with no allocation. A run
/// not sampled never asks for the clock. A sampled one reads it in its
/// first part, and in a later part only once CPU_EVERY has passed since
/// it last read it, so a cursor fetched row by row reads it as seldom as
/// its session reads it for statements. Its CPU time is that of the parts
/// read, in the measure of their time to all of its time.
struct Metering {
    /// What the parts before it grew the meters by, less the meters as the
    /// part working began, while one works.
    metered: Metered,
    /// The CPU time of the parts read likewise, if the run is sampled.
    cpu: Option<u64>,
    /// Reading the CPU clock: the time of the parts read, when it last read
    /// it, if it has, and whether the part working reads it.
    clock: Clock,
    /// The nanoseconds the server's requests of its parts waited for a
    /// worker (RULES.md D2543).
    worker: u64,
}

/// How a sampled run reads the CPU clock (RULES.md D2542).
#[derive(Default)]
struct Clock {
    /// The time between reads.
    every: Duration,
    /// When it last read it, as a part paused, if it has.
    last: Option<Instant>,
    /// The time of the parts read.
    read: Duration,
    /// The part working reads it.
    reading: bool,
}

impl Metering {
    /// A run's metering, reading the CPU clock once in each `every` if
    /// `cpu`.
    fn new(cpu: bool, every: Duration) -> Metering {
        Metering { metered: Metered::default(), cpu: cpu.then_some(0), clock: Clock { every, ..Clock::default() }, worker: 0 }
    }

    /// A part of its work begins on this thread at `now`, of `activity`'s
    /// session.
    fn resumed(&mut self, activity: &Activity, now: Instant) {
        self.worker = self.worker.saturating_add(activity.take_worker_wait());
        self.metered = self.metered.wrapping_less(meter::now());
        let due = self.clock.last.is_none_or(|last| now.saturating_duration_since(last) >= self.clock.every);
        self.clock.reading = self.cpu.is_some() && due;
        if self.clock.reading {
            // A system that tells no CPU time counts the run as reading none.
            self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|t| c.wrapping_sub(t)));
        }
    }

    /// The part working paused at `now`, on the thread it began on, after
    /// working `part`.
    fn paused(&mut self, part: Duration, now: Instant) {
        self.metered = self.metered.wrapping_plus(meter::now());
        if std::mem::take(&mut self.clock.reading) {
            self.cpu = self.cpu.and_then(|c| meter::cpu_nanos().map(|t| c.wrapping_add(t)));
            self.clock.read = self.clock.read.saturating_add(part);
            self.clock.last = Some(now);
        }
    }

    /// What it spent, summed, of its parts' time `busy`.
    fn spent(&self, busy: Duration) -> Spent {
        let m = self.metered;
        Spent {
            cpu: self.cpu.map(|c| in_measure(c, busy, self.clock.read)),
            bytes: (m.bytes_read, m.bytes_written),
            pool: (m.pool_hits, m.pool_misses),
            waits: [0, 0, self.worker],
            plan: 0,
        }
    }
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
            let every = st.ran.statements.cpu_every();
            let mut metering = Metering::new(activity.sampled(now, every), every);
            metering.resumed(activity, now);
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
        let now = Instant::now();
        if let Some(metering) = self.metering.as_mut() {
            metering.resumed(activity, now);
        }
        self.since = Some(now);
    }

    /// Its work paused, until resumed.
    pub(super) fn paused(&mut self) {
        let Some(since) = self.since.take() else { return };
        let now = Instant::now();
        let part = now.saturating_duration_since(since);
        self.busy = self.busy.saturating_add(part);
        if let Some(metering) = self.metering.as_mut() {
            metering.paused(part, now);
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

/// The CPU time `cpu` of parts that took `read` of a run's time `busy`,
/// in the measure of all of it. Parts read in all of its time, or in none
/// that a clock could tell, give it as it is.
fn in_measure(cpu: u64, busy: Duration, read: Duration) -> u64 {
    if read.is_zero() || read >= busy {
        return cpu;
    }
    let scaled = u128::from(cpu).saturating_mul(busy.as_nanos()).checked_div(read.as_nanos()).unwrap_or(0);
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2542, D2546. A run not sampled never
    /// asks for the CPU clock, over all the parts of its work begun and
    /// paused. A sampled one asks as its first part begins and pauses, and
    /// as a later part does only once CPU_EVERY has passed since.
    #[test]
    fn a_run_not_sampled_reads_no_clock() {
        let activity = Activity::default();
        let (every, at) = (Duration::from_secs(1), Instant::now());
        let before = meter::cpu_reads();
        let mut unsampled = Metering::new(false, every);
        for _ in 0..3_u8 {
            unsampled.resumed(&activity, at);
            unsampled.paused(Duration::ZERO, at);
        }
        assert_eq!(meter::cpu_reads(), before, "no read");
        assert_eq!(unsampled.spent(Duration::ZERO).cpu, None);
        let mut sampled = Metering::new(true, every);
        for _ in 0..3_u8 {
            sampled.resumed(&activity, at);
            sampled.paused(Duration::ZERO, at);
        }
        let asked: u64 = if cfg!(target_os = "linux") { 2 } else { 1 };
        assert_eq!(meter::cpu_reads().saturating_sub(before), asked, "a read at each end of the first part");
        sampled.resumed(&activity, at.checked_add(every).unwrap_or(at));
        sampled.paused(Duration::ZERO, at);
        let later: u64 = if cfg!(target_os = "linux") { 4 } else { 1 };
        assert_eq!(meter::cpu_reads().saturating_sub(before), later, "a part a CPU_EVERY later reads it again");
    }

    /// Verifies: [DESIGN] RULES.md D2542. A run's CPU time is that of the
    /// parts that read the clock, in the measure of their time to all of
    /// its time, and as it is if they took all of it or none.
    #[test]
    fn a_runs_cpu_is_its_parts_read_in_measure() {
        let ms = Duration::from_millis;
        assert_eq!(in_measure(300, ms(40), ms(10)), 1200);
        assert_eq!(in_measure(300, ms(10), ms(10)), 300);
        assert_eq!(in_measure(300, ms(10), Duration::ZERO), 300);
        assert_eq!(in_measure(u64::MAX, ms(40), ms(10)), u64::MAX);
    }
}
