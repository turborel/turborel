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
    let tally = Tally {
        text: Arc::new(Text::of("SELECT 1")),
        user: Arc::from("U"),
        calls: 2,
        micros: limit,
        most: limit - 1,
        rows: 0,
        read: 0,
        spilled: u64::MAX,
        last: 0,
    };
    let shown = row(&tally, true);
    assert_eq!(shown[3].to_string(), "2");
    assert!(shown[4].is_null(), "TOTAL_MICROS");
    assert_eq!(shown[5].to_string(), limit.div_euclid(2).to_string(), "MEAN_MICROS");
    assert_eq!(shown[6].to_string(), (limit - 1).to_string(), "MAX_MICROS");
    assert!(shown[9].is_null(), "BYTES_SPILLED");
}
