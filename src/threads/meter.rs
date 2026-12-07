//! \[DESIGN\] What a thread did, counted on the thread itself (RULES.md
//! D2541). It is the bytes it read from files and wrote to them through the
//! file manager (`files.rs`), and the pages its reads found in a buffer
//! pool and missed (`disk/buffer`). Each count is a cell of the thread's
//! own, added to with no atomic and no line another thread writes. A
//! statement reads them as its work begins and as it ends, or pauses, and
//! keeps what they grew by (`db/slow.rs`). So a statement's work that moves
//! between threads, a cursor fetched by one worker and then another, is
//! counted on each. A parallel part's workers count theirs on their own
//! threads, and the part gives what they counted to the thread that reads
//! its results (`exec/parallel/run.rs`).
//!
//! It also times a wait, from its beginning to its end on one thread, for
//! a session's waits by kind (`txn/stop/activity.rs`), and reads the
//! thread's CPU time, for a statement's (`cpu_nanos`).
//!
//! Its cells have no destructor, so a thread ending never finds them gone.
//! The CPU clock's file has one, and is read only while the thread lives.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// \[DESIGN\] What a thread counted, at one moment, or what it counted
/// between two.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metered {
    /// The bytes read from files.
    pub bytes_read: u64,
    /// The bytes written to files.
    pub bytes_written: u64,
    /// The pages a buffer pool held as they were asked for.
    pub pool_hits: u64,
    /// The pages a buffer pool read in, not holding them.
    pub pool_misses: u64,
}

impl Metered {
    /// What the counts grew by from `before`.
    #[must_use]
    pub fn since(self, before: Metered) -> Metered {
        Metered {
            bytes_read: self.bytes_read.saturating_sub(before.bytes_read),
            bytes_written: self.bytes_written.saturating_sub(before.bytes_written),
            pool_hits: self.pool_hits.saturating_sub(before.pool_hits),
            pool_misses: self.pool_misses.saturating_sub(before.pool_misses),
        }
    }

    /// Its counts and `other`'s added.
    #[must_use]
    pub fn plus(self, other: Metered) -> Metered {
        Metered {
            bytes_read: self.bytes_read.saturating_add(other.bytes_read),
            bytes_written: self.bytes_written.saturating_add(other.bytes_written),
            pool_hits: self.pool_hits.saturating_add(other.pool_hits),
            pool_misses: self.pool_misses.saturating_add(other.pool_misses),
        }
    }

    /// Its counts less `other`'s, wrapping, so a sum less one reading and
    /// then plus a later one, by `wrapping_plus`, is the sum and what the
    /// counts grew by between, with no reading kept.
    #[must_use]
    pub(crate) fn wrapping_less(self, other: Metered) -> Metered {
        Metered {
            bytes_read: self.bytes_read.wrapping_sub(other.bytes_read),
            bytes_written: self.bytes_written.wrapping_sub(other.bytes_written),
            pool_hits: self.pool_hits.wrapping_sub(other.pool_hits),
            pool_misses: self.pool_misses.wrapping_sub(other.pool_misses),
        }
    }

    /// Its counts and `other`'s added, wrapping, as `wrapping_less` says.
    #[must_use]
    pub(crate) fn wrapping_plus(self, other: Metered) -> Metered {
        Metered {
            bytes_read: self.bytes_read.wrapping_add(other.bytes_read),
            bytes_written: self.bytes_written.wrapping_add(other.bytes_written),
            pool_hits: self.pool_hits.wrapping_add(other.pool_hits),
            pool_misses: self.pool_misses.wrapping_add(other.pool_misses),
        }
    }
}

/// A thread's cells.
struct Meter {
    read: Cell<u64>,
    written: Cell<u64>,
    hits: Cell<u64>,
    misses: Cell<u64>,
}

std::thread_local! {
    /// This thread's counts.
    static METER: Meter = const {
        Meter { read: Cell::new(0), written: Cell::new(0), hits: Cell::new(0), misses: Cell::new(0) }
    };
    /// When this thread's wait began, while it waits.
    static WAIT_BEGAN: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Adds `n` to the cell `of` picks of this thread's meter.
#[inline]
fn add(of: impl FnOnce(&Meter) -> &Cell<u64>, n: u64) {
    // A thread past its end has no meter, and counts nothing.
    let _ = METER.try_with(|m| {
        let cell = of(m);
        cell.set(cell.get().wrapping_add(n));
    });
}

/// The width of `n` bytes as a count.
fn width(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// `n` more bytes read from a file by this thread.
#[inline]
pub(crate) fn read(n: usize) {
    add(|m| &m.read, width(n));
}

/// `n` more bytes written to a file by this thread.
#[inline]
pub(crate) fn wrote(n: usize) {
    add(|m| &m.written, width(n));
}

/// One more page this thread found in a buffer pool.
#[inline]
pub(crate) fn hit() {
    add(|m| &m.hits, 1);
}

/// One more page this thread had a buffer pool read in.
#[inline]
pub(crate) fn missed() {
    add(|m| &m.misses, 1);
}

/// This thread's counts now.
pub(crate) fn now() -> Metered {
    METER
        .try_with(|m| Metered {
            bytes_read: m.read.get(),
            bytes_written: m.written.get(),
            pool_hits: m.hits.get(),
            pool_misses: m.misses.get(),
        })
        .unwrap_or_default()
}

/// Adds `more`, counted on other threads for this one's work, as a parallel
/// part's workers count theirs.
pub(crate) fn credit(more: Metered) {
    add(|m| &m.read, more.bytes_read);
    add(|m| &m.written, more.bytes_written);
    add(|m| &m.hits, more.pool_hits);
    add(|m| &m.misses, more.pool_misses);
}

/// This thread begins a wait now.
pub(crate) fn wait_began() {
    let _ = WAIT_BEGAN.try_with(|w| w.set(Some(Instant::now())));
}

/// This thread's wait ended now, and how long it took, if it began on it.
pub(crate) fn wait_ended() -> Option<Duration> {
    WAIT_BEGAN.try_with(Cell::take).ok().flatten().map(|began| began.elapsed())
}

/// \[DESIGN\] (RULES.md D2542) The CPU time this thread has run, in
/// nanoseconds, if the system tells it. On Linux it is the first field of
/// `/proc/thread-self/schedstat`, the time the scheduler counted the thread
/// running, the clock a thread's CPU clock reads. The file is opened once
/// by each thread that asks, and read from its start each time, so a read
/// is one system call. The scheduler adds a running thread's time as it
/// switches it out or as its tick comes, so a read is behind by less than
/// a tick, and the time between two reads is exact over many statements.
/// Elsewhere there is none.
pub(crate) fn cpu_nanos() -> Option<u64> {
    #[cfg(test)]
    {
        CPU_READS.with(|r| r.set(r.get().saturating_add(1)));
        if let Some((now, cost)) = FAKE.with(Cell::get) {
            FAKE.with(|f| f.set(Some((now.saturating_add(cost), cost))));
            return Some(now);
        }
    }
    cpu::nanos()
}

/// \[DESIGN\] (RULES.md D4220) The CPU time a read of this thread's CPU
/// clock costs it, in nanoseconds, 0 where there is no clock. A span read
/// at both ends counts about one read's cost beside its work, as each read
/// takes its count partway through, and a span of a statement that reads
/// the clock leaves it out. It is learnt as the thread opens its clock,
/// the median of a few reads timed by the monotonic clock, so a read the
/// scheduler preempted does not count.
pub(crate) fn cpu_read_cost() -> u64 {
    #[cfg(test)]
    if let Some((_, cost)) = FAKE.with(Cell::get) {
        return cost;
    }
    cpu::cost()
}

#[cfg(test)]
std::thread_local! {
    /// The times this thread asked for its CPU time, for a test that a run
    /// not sampled asks for none.
    static CPU_READS: Cell<u64> = const { Cell::new(0) };
    /// A clock a test gives this thread in place of the system's, what it
    /// reads next and what each read costs, so each read moves it by that.
    static FAKE: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

/// The times this thread asked for its CPU time.
#[cfg(test)]
pub(crate) fn cpu_reads() -> u64 {
    CPU_READS.with(Cell::get)
}

/// This thread reads a clock of the test's from now, at `now`, each read
/// costing `cost`, or the system's again if `None`.
#[cfg(test)]
pub(crate) fn fake_cpu(clock: Option<(u64, u64)>) {
    FAKE.with(|f| f.set(clock));
}

/// The test's clock moves by `nanos` of work.
#[cfg(test)]
pub(crate) fn fake_work(nanos: u64) {
    FAKE.with(|f| f.set(f.get().map(|(now, cost)| (now.saturating_add(nanos), cost))));
}

#[cfg(target_os = "linux")]
mod cpu {
    use std::cell::RefCell;
    use std::fs::File;
    use std::os::unix::fs::FileExt;
    use std::time::Instant;

    /// The file of this thread's scheduling counts.
    const SCHEDSTAT: &str = "/proc/thread-self/schedstat";
    /// The bytes read of it, more than its three numbers take.
    const LINE_BYTES: usize = 64;
    /// The radix of its numbers.
    const DECIMAL: u64 = 10;
    /// \[DESIGN\] (RULES.md D4220) The reads timed as a thread opens its
    /// clock, to learn what one costs. Their median is that of the warm
    /// reads, the first of a cold file and a read the scheduler preempted
    /// being at most a few of the nine, and nine reads of about 5
    /// microseconds cost a thread under 50 once.
    const LEARNT_OF: usize = 9;
    /// The fifth of the `LEARNT_OF` reads' times, sorted, their median.
    const MEDIAN: usize = 4;

    /// The file, once opened, or why it is not.
    enum Clock {
        /// Not asked for yet.
        Unopened,
        /// Opened, and what a read of it costs, in nanoseconds.
        Open(File, u64),
        /// It could not be opened, so it is not asked for again.
        Absent,
    }

    std::thread_local! {
        /// This thread's clock.
        static CLOCK: RefCell<Clock> = const { RefCell::new(Clock::Unopened) };
    }

    /// As `cpu_nanos`.
    pub(super) fn nanos() -> Option<u64> {
        CLOCK.try_with(|c| c.try_borrow_mut().ok().and_then(|mut c| read(&mut c))).ok().flatten()
    }

    /// As `cpu_read_cost`.
    pub(super) fn cost() -> u64 {
        let of = |c: &Clock| if let Clock::Open(_, cost) = c { *cost } else { 0 };
        CLOCK.try_with(|c| c.try_borrow().map_or(0, |c| of(&c))).unwrap_or(0)
    }

    /// The clock of `file`, the cost of a read learnt of `LEARNT_OF` reads.
    fn opened(file: File) -> Clock {
        let mut took = [0_u64; LEARNT_OF];
        for t in &mut took {
            let began = Instant::now();
            let _read = line(&file);
            *t = u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX);
        }
        took.sort_unstable();
        let cost = took.get(MEDIAN).copied().unwrap_or(0);
        Clock::Open(file, cost)
    }

    /// The nanoseconds `clock` reads, opening it first if it is not.
    fn read(clock: &mut Clock) -> Option<u64> {
        if matches!(clock, Clock::Unopened) {
            *clock = File::open(SCHEDSTAT).map_or(Clock::Absent, opened);
        }
        let Clock::Open(file, _) = clock else { return None };
        line(file)
    }

    /// The first number of a read of `file`.
    fn line(file: &File) -> Option<u64> {
        let mut line = [0_u8; LINE_BYTES];
        let n = file.read_at(&mut line, 0).ok()?;
        first_number(line.get(..n)?)
    }

    /// The number `line` begins with, in decimal digits.
    pub(in crate::threads) fn first_number(line: &[u8]) -> Option<u64> {
        let digits = line.iter().take_while(|b| b.is_ascii_digit());
        let mut seen = false;
        let mut n: u64 = 0;
        for d in digits {
            seen = true;
            n = n.checked_mul(DECIMAL)?.checked_add(u64::from(d.wrapping_sub(b'0')))?;
        }
        seen.then_some(n)
    }
}

#[cfg(target_os = "linux")]
pub(super) use cpu::first_number;

#[cfg(not(target_os = "linux"))]
mod cpu {
    /// As `cpu_nanos`. No clock is read here.
    pub(super) fn nanos() -> Option<u64> {
        None
    }

    /// As `cpu_read_cost`. No clock is read here, so none costs anything.
    pub(super) fn cost() -> u64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D2541. A thread's counts grow as it
    /// reads, writes, hits and misses, and as it is credited another's, and
    /// what they grew by between two reads is their difference.
    #[test]
    fn a_threads_counts_grow_with_its_work() {
        let before = now();
        read(10);
        wrote(4);
        hit();
        hit();
        missed();
        credit(Metered { bytes_read: 1, bytes_written: 0, pool_hits: 0, pool_misses: 2 });
        let grew = now().since(before);
        assert_eq!(grew, Metered { bytes_read: 11, bytes_written: 4, pool_hits: 2, pool_misses: 3 });
        assert_eq!(grew.plus(grew).pool_misses, 6);
        assert_eq!(Metered::default().since(grew), Metered::default(), "never below 0");
    }

    /// Verifies: [DESIGN] RULES.md D2541. Another thread's counts are its
    /// own, so a thread's work never shows on this one.
    #[test]
    fn another_threads_counts_are_apart() {
        let before = now();
        std::thread::scope(|s| {
            s.spawn(|| {
                read(100);
                hit();
            });
        });
        assert_eq!(now().since(before), Metered::default());
    }

    /// Verifies: [DESIGN] RULES.md D2543. A wait's end gives its length
    /// only once, and only of a wait begun on the thread.
    #[test]
    fn a_wait_ends_once() {
        assert_eq!(wait_ended(), None, "none begun");
        wait_began();
        assert!(wait_ended().is_some());
        assert_eq!(wait_ended(), None, "taken");
    }

    /// Verifies: [DESIGN] RULES.md D2542. The thread's CPU time, where the
    /// system tells it, never goes back between two reads. Its first number
    /// is read of the scheduler's line, and a line of none is none.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_cpu_clock_reads_the_first_number() {
        assert_eq!(first_number(b"123456 789 3\n"), Some(123_456));
        assert_eq!(first_number(b" 1"), None);
        assert_eq!(first_number(b"99999999999999999999999 1"), None, "past a count");
        let first = cpu_nanos().unwrap();
        assert!(cpu_nanos().unwrap() >= first);
    }
}
