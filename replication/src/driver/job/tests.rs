//! Unit tests of when a driver's job tries to start it again (RULES.md
//! D1429, D3640, D3923).

use std::time::Duration;

use super::{due, most_wait};
use crate::vr::VrOptions;

/// Verifies: [DESIGN] RULES.md D1429, D3640, MC/DC of `due`'s two
/// conditions. A try is due once its wait has no time left, whatever the
/// limit did (the first condition alone decides it against the third
/// case), and while time is left only if the database's limit was raised
/// since the job last looked (the second alone decides it against the
/// third). With time left and the limit as it was, no try is due.
/// Regression test (R-TEST-7). A member that met STORAGE.MAX_BYTES waited
/// out its whole wait though its limit was raised meanwhile.
#[test]
fn a_try_is_due_once_its_wait_ends_or_the_limit_is_raised() {
    let left = Duration::from_millis(640);
    assert!(due(Duration::ZERO, false), "its wait ended");
    assert!(due(left, true), "its limit raised");
    assert!(!due(left, false), "neither");
    assert!(due(Duration::ZERO, true), "both");
}

/// Verifies: [DESIGN] RULES.md D3923. A job's waits between tries to start
/// its driver again double up to one view timeout of its interval, so the
/// longest is the view timeout's ticks times the interval, and five times
/// as long at five times the interval.
#[test]
fn the_longest_wait_is_a_view_timeout_of_the_interval() {
    let view_timeout = u32::try_from(VrOptions::default().view_timeout_ticks).unwrap();
    for every in [Duration::from_millis(10), Duration::from_millis(50)] {
        assert_eq!(most_wait(every), every.saturating_mul(view_timeout), "{every:?}");
    }
    assert_eq!(most_wait(Duration::from_millis(50)), most_wait(Duration::from_millis(10)).saturating_mul(5));
}
