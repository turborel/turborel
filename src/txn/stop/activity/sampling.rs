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
//! its rate is learnt in a few reads. Each mean learnt so is left to the
//! database, and a new session draws its first countdown from the last one
//! left, so a database of many short sessions reads about as often as one
//! of a few long ones (RULES.md D2892). Of a database that learnt none, a
//! session reads its first statements, and one read at none for an
//! interval draws again from its own rate. A countdown counts statements and not time, so an idle spell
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

/// \[DESIGN\] (RULES.md D3894) The most statements a countdown's mean may
/// be, so a session that ran fast and then slows is read again within this
/// many statements. No statement takes under a microsecond, so a session
/// runs under 2^20 a second, and 2^24 is the statements of `WINDOW` seconds
/// at that rate. It never cuts a mean a session can learn, and a session
/// that slows is read within the window it is averaged over.
const MOST_MEAN: u64 = 1 << 24;

/// \[DESIGN\] (RULES.md D2546, D3894) The intervals of `CPU_EVERY` the
/// session's rate is averaged over, 16 seconds. Each span between reads
/// weighs by its time, so a burst of one interval moves the rate by a
/// sixteenth of its difference, while a session that slows for good is
/// learnt within the window. A countdown drawn uniform up to twice its
/// mean spreads by 58% of it, so a burst that doubles the rate for one
/// interval moves the mean by 6%, a tenth of the draw's own spread, the
/// fewest intervals, a power of two, that keep it so.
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
    /// The statements run since the last read, or since a session read at
    /// none drew its countdown from its own rate.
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
    /// When its first statement ran, or when it last drew its countdown
    /// from its own rate while read at none, as `nanos` gives it.
    began: AtomicU64,
    /// Whether the statement running reads the clock.
    now: AtomicBool,
}

impl Sampling {
    /// Whether the statement timed at `now` reads the CPU clock, a session
    /// reading it once in each `every`, on average. `learnt` is the
    /// database's countdown mean, as the last session to learn its rate left
    /// it (RULES.md D2892).
    pub(crate) fn sampled(&self, now: Instant, every: Duration, learnt: &AtomicU64) -> bool {
        if self.seed.load(Ordering::Relaxed) == 0 {
            self.begun(nanos(now), learnt.load(Ordering::Relaxed));
        }
        let left = self.left.load(Ordering::Relaxed);
        let since = self.since.load(Ordering::Relaxed).saturating_add(1);
        let read = left <= 1;
        if read {
            self.drawn(nanos(now), since, every, learnt);
        } else {
            self.left.store(left.saturating_sub(1), Ordering::Relaxed);
            self.since.store(since, Ordering::Relaxed);
            if self.last.load(Ordering::Relaxed) == 0 {
                self.unread(nanos(now), since, every);
            }
        }
        self.now.store(read, Ordering::Relaxed);
        read
    }

    /// The session's first statement, at `at`, draws its first countdown
    /// from the database's mean `learnt`. Of none learnt, or of 1, the
    /// countdown is 0 and the statement is read.
    fn begun(&self, at: u64, learnt: u64) {
        self.began.store(at, Ordering::Relaxed);
        self.seed.store(at, Ordering::Relaxed);
        if learnt > 1 {
            self.countdown(learnt.min(MOST_MEAN));
        }
    }

    /// A session read at none of its statements yet draws its countdown again
    /// from its own rate, `since` statements from when it began or last drew,
    /// once that is an `every` before `at`. So a session slower than the one
    /// that taught the database its mean is read within an interval or two.
    fn unread(&self, at: u64, since: u64, every: Duration) {
        let began = self.began.load(Ordering::Relaxed);
        let took = at.saturating_sub(began);
        let every = u64::try_from(every.as_nanos()).unwrap_or(u64::MAX);
        if began == 0 || took < every {
            return;
        }
        let own = u128::from(since).saturating_mul(u128::from(every)).checked_div(u128::from(took)).unwrap_or(0);
        self.countdown(u64::try_from(own).unwrap_or(u64::MAX).clamp(1, MOST_MEAN));
        self.began.store(at, Ordering::Relaxed);
        self.since.store(0, Ordering::Relaxed);
    }

    /// The next countdown drawn at `at`, `since` statements after the last
    /// read, its mean as the module says. A mean learnt of a rate is left
    /// to the database in `learnt`.
    fn drawn(&self, at: u64, since: u64, every: Duration, learnt: &AtomicU64) {
        let last = self.last.load(Ordering::Relaxed);
        let mean = self.mean.load(Ordering::Relaxed);
        let rated = if last == 0 { mean.max(1) } else { self.averaged(at.saturating_sub(last).max(1), since, every) };
        let mean = rated.min(mean.saturating_mul(2).saturating_add(1)).clamp(1, MOST_MEAN);
        self.countdown(mean);
        if last != 0 {
            learnt.store(mean, Ordering::Relaxed);
        }
        self.since.store(0, Ordering::Relaxed);
        self.last.store(at, Ordering::Relaxed);
    }

    /// A countdown drawn of mean `mean`, uniform from 1 to twice it less 1.
    fn countdown(&self, mean: u64) {
        let mut random = Random::new(self.seed.load(Ordering::Relaxed));
        let span = usize::try_from(mean.saturating_mul(2).saturating_sub(1)).unwrap_or(usize::MAX);
        let drawn = u64::try_from(random.below(span)).unwrap_or(0).saturating_add(1);
        self.seed.store(random.state(), Ordering::Relaxed);
        self.left.store(drawn, Ordering::Relaxed);
        self.mean.store(mean, Ordering::Relaxed);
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
        let learnt = AtomicU64::new(0);
        let start = Instant::now();
        let at = |micros: u64| start.checked_add(Duration::from_micros(micros)).unwrap_or(start);
        let every = Duration::from_millis(1);
        assert!(sampling.sampled(at(0), every, &learnt) && sampling.sampled(at(1), every, &learnt), "the first two");
        // A statement each microsecond for a second, a thousand intervals.
        let read = (2..1_000_000).filter(|&t| sampling.sampled(at(t), every, &learnt)).count();
        assert!((500..2_000).contains(&read), "about a thousand, {read}");
        let slow = Sampling::default();
        let all = (0..50_u64).all(|t| slow.sampled(at(t.saturating_mul(2_000)), every, &AtomicU64::new(0)));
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
        let (a, b) = (AtomicU64::new(0), AtomicU64::new(0));
        let start = Instant::now();
        let at = |micros: u64| start.checked_add(Duration::from_micros(micros)).unwrap_or(start);
        let every = Duration::from_millis(1);
        let spell: u64 = 100_000;
        for t in 0..spell {
            assert_eq!(steady.sampled(at(t), every, &a), idle.sampled(at(t), every, &b), "the same before");
        }
        let mean = steady.mean.load(Ordering::Relaxed);
        let mut t = spell;
        loop {
            let read = steady.sampled(at(t), every, &a);
            assert_eq!(read, idle.sampled(at(t.saturating_add(2_000)), every, &b), "the same after, {t}");
            if read {
                break;
            }
            t = t.saturating_add(1);
        }
        let (steady, idle) = (steady.mean.load(Ordering::Relaxed), idle.mean.load(Ordering::Relaxed));
        assert!(mean.abs_diff(steady).saturating_mul(10) <= mean, "steady {mean} {steady}");
        assert!(idle.saturating_mul(4) >= steady.saturating_mul(3) && idle < steady, "moved little, {idle} of {steady}");
    }

    /// Verifies: [DESIGN] RULES.md D2892. A session runs fast for a second
    /// and leaves the database the mean it learnt. A new session, of a
    /// database that learnt a mean as a busier one does, draws its first
    /// countdown from it, so its first statements read none, where a
    /// session of a database that learnt none reads its first two. A new session slower than the mean taught,
    /// a statement each two intervals, draws again from its own rate and is
    /// read within a few statements, and then at each.
    #[test]
    fn a_new_session_draws_from_the_mean_the_database_learnt() {
        let start = Instant::now();
        let at = |micros: u64| start.checked_add(Duration::from_micros(micros)).unwrap_or(start);
        let every = Duration::from_millis(1);
        let learnt = AtomicU64::new(0);
        let first = Sampling::default();
        let read = (0..1_000_000).filter(|&t| first.sampled(at(t), every, &learnt)).count();
        assert!(read > 0 && learnt.load(Ordering::Relaxed) > 100, "learnt {}", learnt.load(Ordering::Relaxed));
        // A mean as a busier database learns, so the first statements' reads
        // are a chance of one in tens of thousands.
        learnt.store(1 << 20, Ordering::Relaxed);
        let next = Sampling::default();
        let early = (1_000_000..1_000_032).filter(|&t| next.sampled(at(t), every, &learnt)).count();
        assert_eq!(early, 0, "none of the first statements of a session after it");
        let slow = Sampling::default();
        let reads: Vec<bool> =
            (0..20_u64).map(|t| slow.sampled(at(t.saturating_mul(2_000).saturating_add(2_000_000)), every, &learnt)).collect();
        let found = reads.iter().position(|&r| r).unwrap_or(reads.len());
        assert!(found <= 4 && reads.iter().skip(found).all(|&r| r), "a slow session read soon, {reads:?}");
    }
}
