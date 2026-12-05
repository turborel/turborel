//! Unit tests of when a driver's job tries to start it again (RULES.md
//! D1429, D3640).

use std::time::Duration;

use super::due;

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
