//! Unit tests of the file system host kind's modes (RULES.md R-TEST-1).

use super::*;

/// Verifies: [EXTENSION] RULES.md D251, D254. An open's mode byte names
/// new, write or read, and any other byte is refused. This is a regression
/// test. Every byte from 2 up was once read as a mode for reading.
#[test]
fn an_open_of_no_mode_is_refused() {
    assert_eq!(mode_of(h::FILES_MODE_NEW).unwrap(), Mode::Create);
    assert_eq!(mode_of(h::FILES_MODE_WRITE).unwrap(), Mode::Write);
    assert_eq!(mode_of(h::FILES_MODE_READ).unwrap(), Mode::Read);
    let e = mode_of(3).unwrap_err();
    assert_eq!(e.state, "38000");
    assert!(e.message.contains("no mode 3"), "{}", e.message);
}
