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
//! thread's CPU time, for a statement's (`cpu_nanos`), of its file of
//! scheduling counts, or of a program's clock of the thread where the
//! database's clocks gave it one (RULES.md D3709).
//!
//! Its cells have no destructor, so a thread ending never finds them gone.
//! The CPU clock's file has one, and is read only while the thread lives.

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::ThreadClock;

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
/// Elsewhere there is none. A thread a program's clock names reads that
/// clock instead, with no file (`clock_given`, RULES.md D3709).
pub(crate) fn cpu_nanos() -> Option<u64> {
    #[cfg(test)]
    CPU_READS.with(|r| r.set(r.get().saturating_add(1)));
    let given = GIVEN.try_with(|g| g.borrow().as_ref().and_then(|(clock, id)| clock.nanos(*id))).ok().flatten();
    given.or_else(cpu::nanos)
}

std::thread_local! {
    /// The clock a program registered that names this thread, and its id
    /// of it (RULES.md D3709).
    static GIVEN: RefCell<Option<(Arc<dyn ThreadClock>, u64)>> = const { RefCell::new(None) };
}

/// \[DESIGN\] Has this thread read its CPU time of `clock`, a program's,
/// by its id `id`, from now, in place of its file of scheduling counts,
/// which is closed if it was open (RULES.md D3709). It reads the same
/// count, so a statement's time read across the change is right.
pub(crate) fn clock_given(clock: Arc<dyn ThreadClock>, id: u64) {
    // A thread ending has no cell left to set, and reads none after.
    let _ = GIVEN.try_with(|g| g.replace(Some((clock, id))));
    cpu::close();
}

#[cfg(test)]
std::thread_local! {
    /// The times this thread asked for its CPU time, for a test that a run
    /// not sampled asks for none.
    static CPU_READS: Cell<u64> = const { Cell::new(0) };
}

/// The times this thread asked for its CPU time.
#[cfg(test)]
pub(crate) fn cpu_reads() -> u64 {
    CPU_READS.with(Cell::get)
}

#[cfg(target_os = "linux")]
mod cpu {
    use std::cell::RefCell;
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    /// The file of this thread's scheduling counts.
    const SCHEDSTAT: &str = "/proc/thread-self/schedstat";
    /// The bytes read of it, more than its three numbers take.
    const LINE_BYTES: usize = 64;
    /// The radix of its numbers.
    const DECIMAL: u64 = 10;

    /// The file, once opened, or why it is not.
    enum Clock {
        /// Not asked for yet.
        Unopened,
        /// Opened.
        Open(File),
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

    /// Closes this thread's file, if it is open, as a program's clock is
    /// read in its place. It is not opened again.
    pub(super) fn close() {
        // A thread ending has no file left to close.
        let _ = CLOCK.try_with(|c| c.try_borrow_mut().map(|mut c| *c = Clock::Absent));
    }

    /// The nanoseconds `clock` reads, opening it first if it is not.
    fn read(clock: &mut Clock) -> Option<u64> {
        if matches!(clock, Clock::Unopened) {
            *clock = File::open(SCHEDSTAT).map_or(Clock::Absent, Clock::Open);
        }
        let Clock::Open(file) = clock else { return None };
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

    /// Nothing, as no file is held here.
    pub(super) fn close() {}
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

    /// A program's clock that reads each thread as 42 nanoseconds in.
    #[derive(Debug)]
    struct Fixed;

    impl ThreadClock for Fixed {
        fn this_thread(&self) -> Option<u64> {
            Some(7)
        }

        fn nanos(&self, id: u64) -> Option<u64> {
            (id == 7).then_some(42)
        }
    }

    /// Verifies: [DESIGN] RULES.md D3709. A thread a program's clock is
    /// given to reads its CPU time of that clock from then, by its id, and
    /// another thread reads its own as before.
    #[test]
    fn a_thread_given_a_clock_reads_it() {
        std::thread::spawn(|| {
            let before = cpu_nanos();
            clock_given(Arc::new(Fixed), 7);
            assert_eq!(cpu_nanos(), Some(42), "after {before:?}");
        })
        .join()
        .unwrap();
        assert_ne!(cpu_nanos(), Some(42), "this thread's own");
    }
}
