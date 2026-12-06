//! Unit tests of when a checkpoint comes due by time (RULES.md D3960,
//! R-TEST-1).

use super::*;

/// The period of these tests, a second.
const SECOND_MS: i128 = 1_000;

/// A second in the clock's microseconds.
const SECOND_MICROS: i64 = 1_000_000;

/// Verifies: [DESIGN] RULES.md D3960, MC/DC of `left` (R-TEST-8). With a
/// period, something logged, and the period passed, a checkpoint is due
/// now. Each condition turned alone changes the outcome. A period of zero
/// and nothing logged each give none, and a microsecond short gives that
/// microsecond left. Neither the log nor the clock is read for a period
/// of zero.
#[test]
fn due_by_time_on_each_side_of_the_bound() {
    assert_eq!(left(SECOND_MS, || true, || SECOND_MICROS), Some(Duration::ZERO), "every condition true: due now");
    assert_eq!(left(0, || true, || SECOND_MICROS), None, "zero takes none by time");
    assert_eq!(left(SECOND_MS, || false, || SECOND_MICROS), None, "nothing logged, an idle database");
    assert_eq!(left(SECOND_MS, || true, || SECOND_MICROS - 1), Some(Duration::from_micros(1)), "a microsecond short");
    assert_eq!(left(SECOND_MS, || true, || 3 * SECOND_MICROS), Some(Duration::ZERO), "long past");
    let read = std::cell::Cell::new(false);
    assert_eq!(left(-1, || read.replace(true), || i64::from(read.replace(true))), None);
    assert!(!read.get(), "neither the log nor the clock read for no period");
}

/// Verifies: [DESIGN] RULES.md D3960. On a clock set by hand, the period
/// begins at the first look and again as a checkpoint ends, and the
/// microseconds elapsed are counted from there. What a checkpoint's record
/// left in the log counts as nothing logged, and a record after it as
/// something.
#[test]
fn the_period_begins_at_the_first_look_and_each_checkpoint() {
    let period = Period::default();
    assert_eq!(period.elapsed(5 * SECOND_MICROS), 0, "begun at the first look");
    assert_eq!(period.elapsed(6 * SECOND_MICROS), SECOND_MICROS);
    period.begin(10 * SECOND_MICROS, Lsn(400));
    assert_eq!(period.elapsed(10 * SECOND_MICROS + 7), 7, "begun again as a checkpoint ended");
    assert_eq!((period.logged_by(Lsn(400)), period.logged_by(Lsn(401))), (false, true));
    assert!(Period::default().logged_by(Lsn(1)), "before the first checkpoint");
}

/// Verifies: [DESIGN] RULES.md D3960, MC/DC of `looks_between`
/// (R-TEST-8). The job's thread is asked to look unless a look is already
/// noted after now and by the time asked. One noted past it, or already
/// gone by, is asked again.
#[test]
fn the_thread_is_asked_once_a_period() {
    assert!(looks_between(20, 10, 30), "both conditions true: noted");
    assert!(!looks_between(5, 10, 30), "gone by");
    assert!(!looks_between(40, 10, 30), "past the time asked");
    let period = Period::default();
    assert!(period.wake(10, 30), "none noted");
    assert!(!period.wake(12, 32), "a look at 30 comes by 32");
    assert!(period.wake(12, 25), "sooner than 30");
    assert!(period.wake(26, 50), "the look at 25 gone by");
}
