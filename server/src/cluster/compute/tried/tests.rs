use super::*;
use turborel::error::Code;

/// A tick of 10 ms and a wait for the log of 1 s.
const TIMING: (Duration, Duration) = (Duration::from_millis(10), Duration::from_secs(1));

/// A failure saying `msg`, of `code`.
fn failure(code: Code, msg: &str) -> SqlError {
    SqlError::new(code, msg.to_owned())
}

/// Verifies: [EXTENSION] RULES.md D4282. The wait after the first failure
/// is one tick and doubles at each failure after, 10, 20, 40 ms, up to the
/// wait for the log, which it never passes however many failed, and a wait
/// for the log shorter than a tick still waits a tick.
#[test]
fn the_wait_doubles_from_a_tick_up_to_the_wait_for_the_log() {
    let ms = Duration::from_millis;
    assert_eq!(backoff(1, TIMING), ms(10));
    assert_eq!(backoff(2, TIMING), ms(20));
    assert_eq!(backoff(3, TIMING), ms(40));
    assert_eq!(backoff(7, TIMING), ms(640));
    assert_eq!(backoff(8, TIMING), ms(1000), "1280 ms is past the wait for the log");
    assert_eq!(backoff(u64::MAX, TIMING), ms(1000));
    assert_eq!(backoff(3, (ms(10), ms(5))), ms(10));
}

/// Verifies: [EXTENSION] RULES.md D4282, D4283. A failed try puts the next
/// off by the wait, which is not due a moment before it and is due at it.
/// The failures are counted and the last is kept. One is told when it is
/// the first, or differs from the one before in its words or its code, and
/// not when it differs only in the numbers it names. Once the node serves,
/// none is counted, none kept, and a try is due at once.
#[test]
fn failures_put_tries_off_and_are_told_once_each_change() {
    let tried = Tried::default();
    let at = Duration::from_secs(5);
    assert!(tried.due(Duration::ZERO) && !tried.failing() && tried.shown() == (0, None));
    let behind = failure(Code::Io, "the log is committed through 40 only, short of the claim at 52");
    assert!(tried.failed(&behind, at, TIMING), "the first is told");
    assert!(!tried.due(at.saturating_add(Duration::from_millis(9))) && tried.due(at.saturating_add(Duration::from_millis(10))));
    let moved = failure(Code::Io, "the log is committed through 41 only, short of the claim at 1052");
    assert!(!tried.failed(&moved, at, TIMING), "the same but for its numbers is not told again");
    assert!(!tried.due(at.saturating_add(Duration::from_millis(19))) && tried.due(at.saturating_add(Duration::from_millis(20))));
    assert!(tried.failed(&failure(Code::Connection, &moved.msg), at, TIMING), "another code is told");
    assert!(tried.failed(&failure(Code::Connection, "the request was lost"), at, TIMING), "other words are told");
    assert!(tried.failing());
    assert_eq!(tried.shown(), (4, Some("the request was lost".to_owned())));
    tried.served();
    assert!(tried.due(at) && !tried.failing() && tried.shown() == (0, None));
}
