//! Unit tests of the sizes the system views show. A count up to the
//! largest a column of counts holds is shown, and one past it is the null
//! value (RULES.md D1165, R-TEST-1).

use super::maybe;
use crate::value::{BIGINT_PRECISION, pow10};

/// Verifies: [DESIGN] RULES.md D1165, a count the views show. One up to the
/// largest a column of counts holds is shown as itself. One past it, and
/// none, are the null value, never a number no column of counts holds.
/// Regression test (R-TEST-7). A count from 10^18 up to the largest `i64`
/// was let through, and the system table's row then failed its column of
/// 18 digits.
#[test]
fn a_count_past_a_bigint_is_shown_as_null() {
    let limit = pow10(BIGINT_PRECISION).and_then(|l| u64::try_from(l).ok()).expect("10^18 is a u64");
    let largest = limit - 1;
    assert_eq!(maybe(Some(largest)).to_string(), largest.to_string());
    assert!(maybe(Some(limit)).is_null());
    assert!(maybe(Some(u64::try_from(i64::MAX).expect("the largest i64 is a u64"))).is_null());
    assert!(maybe(Some(u64::MAX)).is_null());
    assert!(maybe(None).is_null());
}
