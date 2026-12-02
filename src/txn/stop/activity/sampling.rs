//! \[DESIGN\] Which of a session's statements read the thread's CPU clock
//! (RULES.md D2542, D2546). A read costs a system call and the kernel's
//! formatting of the scheduler's line, about 5 microseconds, and a
//! statement reads it at each span of its work, about six times for a
//! query of one row, so reading it for every statement would cost such a
//! query several times its own work. So a session reads it for about one
//! statement in each `CPU_EVERY`, whatever its rate, and its cost is
//! bounded by the session's time and not by its statements.
//!
//! The statement read is chosen by a countdown of statements, not by the
//! clock, so it is not the first after an idle spell, which is often a
//! statement of another kind. Each countdown is drawn at random, uniform
//! from 1 to twice its mean less 1, by SplitMix64 (`vector/random.rs`),
//! seeded by the time of the session's first statement. Its mean is the
//! statements the session runs in a `CPU_EVERY` by its rate averaged over
//! the last `WINDOW` intervals, at most twice the last mean and 1 more, so
//! a new session's first reads come quickly and its rate is learnt in a
//! few. A countdown counts statements and not time, so an idle spell
//! cannot change which statement after it is read, and a burst after it
//! moves the mean of the next countdown by its share of the window alone.
//! Every statement is as likely to be read as the one before it, so
//! CPU_MICROS, scaled by CALLS over CPU_CALLS, estimates the CPU of every
//! call without bias (RULES.md D2547).
//!
//! Only the session's statements write it, one at a time, so each count
//! is a relaxed load and store.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::vector::random::Random;

/// \[DESIGN\] (RULES.md D2542) The time a session reads the CPU clock in
/// once, on average. A read of a statement costs about 30 microseconds,
/// six reads of 5 each as profiled on a query of one row, so one a second
/// costs a busy session 0.003% of its thread, below any benchmark's
/// spread, while a session running a second gives a sample a second.
pub const CPU_EVERY: Duration = Duration::from_secs(1);

/// The most statements a countdown's mean may be, so a session that ran
/// fast and then slows is read again within this many statements.
const MOST_MEAN: u64 = 1 << 24;

/// \[DESIGN\] (RULES.md D2546) The intervals of `CPU_EVERY` the session's
/// rate is averaged over, 16 seconds. Each span between reads weighs by
/// its time, so a burst of one interval moves the rate by a sixteenth of
/// its difference, while a session that slows for good is learnt within
/// the window.
const WINDOW: u64 = 16;

/// The bits of the average rate below its unit, so a session of a few
/// statements an interval is not rounded down at each span to 1.
const FRACTION: u32 = 16;

/// The instant times are counted from, the first asked for.
static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Nanoseconds from `EPOCH` to `now`, at least 1, so 0 means none.
fn nanos(now: Instant) -> u64 {
    let epoch = *EPOCH.get_or_init(|| now);
    u64::try_from(now.saturating_duration_since(epoch).as_nanos()).unwrap_or(u64::MAX).max(1)
}

/// A session's choice of the statements that read the CPU clock.
#[derive(Debug, Default)]
pub(crate) struct Sampling {
    /// The statements left to the next read, it among them, 0 for the next.
    left: AtomicU64,
    /// The statements run since the last read.
    since: AtomicU64,
    /// When the last read was, as `nanos` gives it, 0 for none.
    last: AtomicU64,
    /// The mean of the last countdown.
    mean: AtomicU64,
    /// The statements in each interval by the session's average rate, in
    /// units of 1 over 2 to the `FRACTION`, at least 1, 0 before a span is
    /// measured.
    rate: AtomicU64,
    /// The state of its sequence, 0 before it is seeded.
    seed: AtomicU64,
    /// Whether the statement running reads the clock.
    now: AtomicBool,
}

impl Sampling {
    /// Whether the statement timed at `now` reads the CPU clock, a session
    /// reading it once in each `every`, on average.
    pub(crate) fn sampled(&self, now: Instant, every: Duration) -> bool {
        let left = self.left.load(Ordering::Relaxed);
        let since = self.since.load(Ordering::Relaxed).saturating_add(1);
        let read = left <= 1;
        if read {
            self.drawn(nanos(now), since, every);
        } else {
            self.left.store(left.saturating_sub(1), Ordering::Relaxed);
            self.since.store(since, Ordering::Relaxed);
        }
        self.now.store(read, Ordering::Relaxed);
        read
    }

    /// The next countdown drawn at `at`, `since` statements after the last
    /// read, its mean as the module says.
    fn drawn(&self, at: u64, since: u64, every: Duration) {
        let last = self.last.load(Ordering::Relaxed);
        let rated = if last == 0 { 1 } else { self.averaged(at.saturating_sub(last).max(1), since, every) };
        let grown = self.mean.load(Ordering::Relaxed).saturating_mul(2).saturating_add(1);
        let mean = rated.min(grown).clamp(1, MOST_MEAN);
        let seed = match self.seed.load(Ordering::Relaxed) {
            0 => at,
            seed => seed,
        };
        let mut random = Random::new(seed);
        let span = usize::try_from(mean.saturating_mul(2).saturating_sub(1)).unwrap_or(usize::MAX);
        let drawn = u64::try_from(random.below(span)).unwrap_or(0).saturating_add(1);
        self.seed.store(random.state(), Ordering::Relaxed);
        self.left.store(drawn, Ordering::Relaxed);
        self.mean.store(mean, Ordering::Relaxed);
        self.since.store(0, Ordering::Relaxed);
        self.last.store(at, Ordering::Relaxed);
    }

    /// The session's rate averaged with `since` statements run in `took`
    /// nanoseconds, the span weighing by its share of the window and at
    /// most the whole of it, rounded to whole statements.
    fn averaged(&self, took: u64, since: u64, every: Duration) -> u64 {
        let every = u128::from(u64::try_from(every.as_nanos()).unwrap_or(u64::MAX));
        let took = u128::from(took);
        let measured = (u128::from(since) << FRACTION).saturating_mul(every).checked_div(took).unwrap_or(0);
        let window = every.saturating_mul(u128::from(WINDOW)).max(1);
        let weight = took.min(window);
        let rate = match u128::from(self.rate.load(Ordering::Relaxed)) {
            0 => measured,
            old => old
                .saturating_mul(window.saturating_sub(weight))
                .saturating_add(measured.saturating_mul(weight))
                .checked_div(window)
                .unwrap_or(0),
        };
        let rate = u64::try_from(rate).unwrap_or(u64::MAX).max(1);
        self.rate.store(rate, Ordering::Relaxed);
        rate.saturating_add(1 << (FRACTION - 1)) >> FRACTION
    }

    /// Whether the statement running reads the clock.
    pub(crate) fn reading(&self) -> bool {
        self.now.load(Ordering::Relaxed)
    }

    /// The statement running reads it no longer, as it ends.
    pub(crate) fn ended(&self) {
        self.now.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2542, D2546. A session reads the clock
    /// for its first two statements, then less often as its rate is learnt.
    /// Of a session running fast for many statements, about one in each
    /// `every` is read, and of one whose every statement takes longer than
    /// `every`, each is.
    #[test]
    fn a_session_reads_about_one_statement_each_interval() {
        let sampling = Sampling::default();
        let start = Instant::now();
        let at = |micros: u64| start.checked_add(Duration::from_micros(micros)).unwrap_or(start);
        let every = Duration::from_millis(1);
        assert!(sampling.sampled(at(0), every) && sampling.sampled(at(1), every), "the first two");
        // A statement each microsecond for a second, a thousand intervals.
        let read = (2..1_000_000).filter(|&t| sampling.sampled(at(t), every)).count();
        assert!((500..2_000).contains(&read), "about a thousand, {read}");
        let slow = Sampling::default();
        let all = (0..50_u64).all(|t| slow.sampled(at(t.saturating_mul(2_000)), every));
        assert!(all, "a statement each two intervals is read each time");
    }

    /// Verifies: [DESIGN] RULES.md D2546. Two sessions run the same
    /// statements, one each microsecond, the second after an idle spell
    /// of two intervals at the hundredth. Which statements are read is the
    /// same for both up to the first read after the spell, and the mean of
    /// the countdown drawn there moves by about the spell's share of the
    /// window, less than a quarter, where a rate taken since the last read
    /// alone would have fallen to a third or less.
    #[test]
    fn an_idle_spell_moves_the_countdown_little() {
        let (steady, idle) = (Sampling::default(), Sampling::default());
        let start = Instant::now();
        let at = |micros: u64| start.checked_add(Duration::from_micros(micros)).unwrap_or(start);
        let every = Duration::from_millis(1);
        let spell: u64 = 100_000;
        for t in 0..spell {
            assert_eq!(steady.sampled(at(t), every), idle.sampled(at(t), every), "the same before");
        }
        let mean = steady.mean.load(Ordering::Relaxed);
        let mut t = spell;
        loop {
            let read = steady.sampled(at(t), every);
            assert_eq!(read, idle.sampled(at(t.saturating_add(2_000)), every), "the same after, {t}");
            if read {
                break;
            }
            t = t.saturating_add(1);
        }
        let (steady, idle) = (steady.mean.load(Ordering::Relaxed), idle.mean.load(Ordering::Relaxed));
        assert!(mean.abs_diff(steady).saturating_mul(10) <= mean, "steady {mean} {steady}");
        assert!(idle.saturating_mul(4) >= steady.saturating_mul(3) && idle < steady, "moved little, {idle} of {steady}");
    }
}
