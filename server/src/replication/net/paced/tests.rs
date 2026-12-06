//! Unit tests of how long a link's steps and silence may run, and when it
//! is told slow (RULES.md R-TEST-1, D4060, D4061).

use std::time::Duration;

use turborel_replication::SILENT_TICKS;
use turborel_replication::vr::VIEW_TIMEOUT_TICKS;

use super::{Pace, Slow};

/// The tick of these tests.
const TICK: Duration = Duration::from_millis(100);

/// The time three ticks give a step.
const FLOOR: Duration = Duration::from_millis(300);

/// The milliseconds `n`.
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Verifies: [DESIGN] RULES.md D4060. A link to a member never measured,
/// or measured fast, gives each step three ticks and keeps a silence of
/// `SILENT_TICKS`, as before. One whose round trips outlast the ticks
/// gives a step twice its retransmission timeout, the smoothed round trip
/// and four of its variation by RFC 6298, and keeps a silence as long and
/// a tick, each at most a view timeout.
#[test]
fn a_step_and_a_silence_follow_the_round_trip_measured() {
    let mut pace = Pace::default();
    assert_eq!(pace.step(FLOOR, TICK), FLOOR);
    assert_eq!(pace.silence(TICK), SILENT_TICKS);
    pace.made(ms(5), Some(ms(2)), FLOOR);
    assert_eq!(pace.step(FLOOR, TICK), FLOOR, "a fast link keeps the floor");
    assert_eq!(pace.silence(TICK), SILENT_TICKS);
    let mut far = Pace::default();
    far.made(ms(200), Some(ms(60)), FLOOR);
    // RTO = 60 + 4 * 30 = 180 ms, a step two of it.
    assert_eq!(far.step(FLOOR, TICK), ms(360));
    assert_eq!(far.silence(TICK), 5, "360 ms is four ticks, and one more");
    far.made(ms(200), Some(ms(60)), FLOOR);
    // RTTVAR = 3/4 * 30 + 1/4 * 0 = 22.5, SRTT stays 60: RTO 150 ms.
    assert_eq!(far.step(FLOOR, TICK), FLOOR, "a steady round trip narrows its variation");
    let mut farther = Pace::default();
    farther.made(ms(2_000), Some(ms(600)), FLOOR);
    let view_timeout = TICK.saturating_mul(u32::try_from(VIEW_TIMEOUT_TICKS).unwrap());
    assert_eq!(farther.step(FLOOR, TICK), view_timeout, "at most a view timeout");
    assert_eq!(farther.silence(TICK), VIEW_TIMEOUT_TICKS);
    assert_eq!(farther.round_trip(), Some(ms(600)));
}

/// Verifies: [DESIGN] RULES.md D4060. An attempt that runs out doubles
/// the next attempt's step, as TCP backs its timer off, so a link whose
/// first handshake outlasts three ticks is still made. A link made takes
/// the doubling back.
#[test]
fn an_attempt_run_out_doubles_the_next() {
    let mut pace = Pace::default();
    pace.ran_out(FLOOR, FLOOR);
    assert_eq!(pace.step(FLOOR, TICK), ms(600));
    pace.ran_out(ms(600), FLOOR);
    assert_eq!(pace.step(FLOOR, TICK), ms(1_000), "a view timeout at most");
    pace.made(ms(5), Some(ms(2)), FLOOR);
    assert_eq!(pace.step(FLOOR, TICK), FLOOR);
}

/// Verifies: [DESIGN] RULES.md D4061. A link is told slow once its round
/// trip or its handshake passes half the time three ticks give a step, or
/// an attempt runs out, each once while it stays so. A link fast again is
/// told nothing, and told again once it is slow again. MC/DC of the three
/// ways a link is slow.
#[test]
fn a_link_is_told_slow_once_past_half_its_ticks() {
    let mut pace = Pace::default();
    assert_eq!(pace.made(ms(140), Some(ms(40)), FLOOR), None, "within half");
    assert_eq!(pace.made(ms(160), Some(ms(40)), FLOOR), Some(Slow::Handshake(ms(160))));
    assert_eq!(pace.made(ms(170), Some(ms(40)), FLOOR), None, "told once");
    assert_eq!(pace.made(ms(400), Some(ms(151)), FLOOR), Some(Slow::RoundTrip(ms(151))));
    assert_eq!(pace.ran_out(FLOOR, FLOOR), Some(Slow::Unfinished(FLOOR)));
    assert_eq!(pace.ran_out(ms(600), FLOOR), None, "told once");
    assert_eq!(pace.slow(FLOOR), Some(Slow::Unfinished(ms(600))));
    assert_eq!(pace.made(ms(10), Some(ms(2)), FLOOR), None, "fast again");
    assert_eq!(pace.slow(FLOOR), None);
    assert_eq!(pace.made(ms(160), Some(ms(2)), FLOOR), Some(Slow::Handshake(ms(160))), "slow again");
    assert_eq!(Slow::RoundTrip(ms(1)).measured(), "round trip");
    assert_eq!(Slow::Unfinished(ms(3)).took(), ms(3));
}
