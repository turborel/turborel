//! Unit tests of the system's calls, on the system the tests run on.

use std::io::ErrorKind;

use super::*;

/// Spins this thread on the processor for about `rounds` million steps.
fn spin(rounds: u64) {
    let mut n = 0_u64;
    for _ in 0..rounds.saturating_mul(1_000_000) {
        n = std::hint::black_box(n.wrapping_add(1));
    }
}

/// Verifies: [DESIGN] RULES.md D3708. The limit of open files reads a soft
/// limit no greater than the hard one. Set as it is, it is taken. Lowered
/// by one and set back, each reads as set, and a soft limit past the hard
/// one is refused, the limit left as it was. Where the crate makes no such
/// call, each says so.
#[test]
fn the_limit_of_open_files_is_read_and_set() {
    if !OPEN_FILES {
        assert_eq!(open_files().unwrap_err().kind(), ErrorKind::Unsupported);
        assert_eq!(
            set_open_files(OpenFiles { soft: Bound::Unlimited, hard: Bound::Unlimited }).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(most_open_files(), None);
        return;
    }
    let now = open_files().unwrap();
    let soft = now.soft.finite().expect("a test runs under a finite soft limit");
    assert!(now.hard.finite().is_none_or(|hard| soft <= hard), "{now:?}");
    set_open_files(now).unwrap();
    let lower = OpenFiles { soft: Bound::Finite(soft.saturating_sub(1)), hard: now.hard };
    set_open_files(lower).unwrap();
    assert_eq!(open_files().unwrap(), lower);
    set_open_files(now).unwrap();
    assert_eq!(open_files().unwrap(), now);
    if let Bound::Finite(hard) = now.hard {
        let past = OpenFiles { soft: Bound::Finite(hard.saturating_add(1)), hard: now.hard };
        assert!(set_open_files(past).is_err(), "a soft limit past the hard one");
        assert_eq!(open_files().unwrap(), now, "left as it was");
    }
    if cfg!(target_os = "macos") {
        assert!(most_open_files().is_some_and(|most| most > 0), "macOS tells its bound");
    } else {
        assert_eq!(most_open_files(), None);
    }
}

/// Verifies: [DESIGN] RULES.md D3709. A thread's CPU clock reads the time
/// it spent, which grows as it spins, and another thread reads it while it
/// runs. Where the crate makes no such call, each says so.
#[test]
fn a_threads_clock_is_read_by_another_while_it_runs() {
    if !THREAD_CLOCKS {
        assert_eq!(this_thread().unwrap_err().kind(), ErrorKind::Unsupported);
        assert_eq!(thread_nanos(0).unwrap_err().kind(), ErrorKind::Unsupported);
        return;
    }
    let me = this_thread().unwrap();
    let before = thread_nanos(me).unwrap();
    spin(20);
    assert!(thread_nanos(me).unwrap() > before, "it grew as it spun");
    let (sent, taken) = std::sync::mpsc::channel();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let other = std::thread::spawn(move || {
        let id = this_thread().unwrap();
        spin(20);
        sent.send(id).unwrap();
        stopped.recv().unwrap();
    });
    let id = taken.recv().unwrap();
    assert!(thread_nanos(id).unwrap() > 0, "read of another thread while it runs");
    stop.send(()).unwrap();
    other.join().unwrap();
}

/// The most the scheduling counts in `/proc` may lag the clock, one tick
/// of the scheduler at Linux's least rate of 100 a second. The counts
/// take in the time a thread runs at each tick and switch, and the clock
/// that time and the slice under way.
const TICK_NANOS: u64 = 10_000_000;

/// Verifies: [DESIGN] RULES.md D3709, D3570. On Linux a thread's CPU clock
/// reads the time its scheduling counts in `/proc` read, the first number
/// of its `schedstat`, as both are the scheduler's count of the time the
/// thread ran. Read after a spin, the counts are never past the clock read
/// after them, and behind it by no more than a tick of the scheduler, the
/// slice the clock takes in and the counts not yet, so the database's
/// CPU_MICROS means the same by either.
#[test]
fn a_threads_clock_reads_as_its_scheduling_counts() {
    if !THREAD_CLOCKS {
        return;
    }
    let me = this_thread().unwrap();
    spin(50);
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    let counted: u64 = text.split_whitespace().next().unwrap().parse().unwrap();
    let clock = thread_nanos(me).unwrap();
    assert!(counted > 0 && counted <= clock, "{counted} <= {clock}");
    assert!(clock.saturating_sub(counted) <= TICK_NANOS, "{counted} and {clock} within a tick");
}
