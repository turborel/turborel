//! Unit tests of the rows STATEMENT_STATISTICS shows (R-TEST-1).

use std::sync::Arc;

use super::{Text, row};
use crate::txn::Tally;
use crate::value::{BIGINT_PRECISION, pow10};

/// Verifies: [DESIGN] RULES.md D1165, a tally past what a column of counts
/// holds is the null value. A statement's microseconds of 10^18 are shown
/// as the null value, and its calls below that as themselves. Regression
/// test (R-TEST-7). Each tally was shown as itself, so a tally from 10^18
/// up failed its column of 18 digits and the table could not be read.
#[test]
fn a_tally_past_a_bigint_is_shown_as_null() {
    let limit = pow10(BIGINT_PRECISION).and_then(|l| u64::try_from(l).ok()).expect("10^18 is a u64");
    let mut tally = Tally::new(Arc::new(Text::of("SELECT 1")), Arc::from("U"), 0);
    (tally.calls, tally.micros, tally.most, tally.spilled) = (2, limit, limit - 1, u64::MAX);
    let shown = row(&tally, true, 0);
    assert_eq!(shown[3].to_string(), "2");
    assert!(shown[4].is_null(), "TOTAL_MICROS");
    assert_eq!(shown[5].to_string(), limit.div_euclid(2).to_string(), "MEAN_MICROS");
    assert_eq!(shown[6].to_string(), (limit - 1).to_string(), "MAX_MICROS");
    assert!(shown[9].is_null(), "BYTES_SPILLED");
}

/// Verifies: [EXTENSION] RULES.md D2540, D2547, D2550. A row shows what the
/// calls spent past LAST_RUN, in order. The CPU time is the null value
/// while no call read the clock, and else the time of the calls read
/// scaled to all of them. Nanoseconds are shown as whole microseconds.
/// The plan identifier is the null value of none noted, and the row ends
/// with when the tallies began.
#[test]
fn a_row_shows_what_its_calls_spent() {
    use crate::txn::Spent;
    let mut tally = Tally::new(Arc::new(Text::of("SELECT 1")), Arc::from("U"), 0);
    let unspent = row(&tally, true, 0);
    assert!(unspent[11].is_null(), "CPU_MICROS of none read");
    assert!(unspent[20].is_null(), "PLAN_ID of none noted");
    tally.spent = Spent { cpu: Some(2_999), bytes: (8, 9), pool: (3, 1), waits: [1_000, 2_000, 5_500], plan: 0xab };
    (tally.calls, tally.cpu_calls) = (3, 1);
    let shown: Vec<String> = row(&tally, true, 0).iter().map(ToString::to_string).collect();
    assert_eq!(shown[11..20], ["8", "1", "8", "9", "3", "1", "1", "2", "5"]);
    assert_eq!(shown[20], "00000000000000ab");
    assert_eq!(shown.len(), 22);
}
