//! Unit tests of when the job that opens a database again once its log
//! failed tries (RULES.md D3820).

use super::*;

/// A job whose first try is due at `now`.
fn job(now: Instant) -> ReopenJob {
    ReopenJob { tries: Mutex::new(Tries::new(now)) }
}

/// Verifies: [DESIGN] RULES.md D3820. A database owed opening again is
/// tried at once, then after one look, then after two, each wait twice the
/// last, and not between.
#[test]
fn tries_wait_twice_as_long_each_time() {
    let start = Instant::now();
    let job = job(start);
    assert!(job.due(start, true), "at once");
    assert!(!job.due(start, true), "not again at once");
    let one = start.checked_add(LOOK).unwrap();
    assert!(job.due(one, true), "a look later");
    let almost = one.checked_add(LOOK).unwrap();
    assert!(!job.due(almost, true), "the next wait is two looks");
    assert!(job.due(one.checked_add(LOOK.saturating_mul(2)).unwrap(), true), "two looks later");
}

/// Verifies: [DESIGN] RULES.md D3820. The waits grow no longer than
/// `MOST_WAITS` looks.
#[test]
fn tries_wait_at_most_so_many_looks() {
    let mut now = Instant::now();
    let job = job(now);
    for _ in 0_u32..20 {
        assert!(job.due(now, true));
        now = job.tries.lock().unwrap().at;
    }
    assert_eq!(job.tries.lock().unwrap().wait, LOOK.saturating_mul(MOST_WAITS));
}

/// Verifies: [DESIGN] RULES.md D3820. A database not owed opening again is
/// never tried. Once it has run `MOST_WAITS` looks unstopped its waits
/// begin again from one look, and not before.
#[test]
fn waits_begin_again_after_a_calm() {
    let start = Instant::now();
    let job = job(start);
    assert!(!job.due(start, false), "not owed, not tried");
    assert!(job.due(start, true));
    assert!(job.due(start.checked_add(LOOK).unwrap(), true));
    let soon = start.checked_add(LOOK.saturating_mul(3)).unwrap();
    assert!(!job.due(soon, false));
    assert_eq!(job.tries.lock().unwrap().wait, LOOK.saturating_mul(4), "no calm yet");
    let calm = start.checked_add(LOOK.saturating_mul(MOST_WAITS + 4)).unwrap();
    assert!(!job.due(calm, false));
    assert_eq!(job.tries.lock().unwrap().wait, LOOK, "begun again");
    assert!(job.due(calm, true), "a stop after the calm is tried at once");
}
