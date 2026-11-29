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

/// Verifies: [DESIGN] RULES.md D1165, the counts the views show. ROW_COUNT
/// of TABLE_STATISTICS and COLUMN_STORAGE, and SEARCHES and ENTRIES_READ of
/// INDEX_STATISTICS, are nullable, as each is shown by `maybe` and so is
/// null past what a column of counts holds. Regression test (R-TEST-7).
/// They were NOT NULL, and a count past 10^18 failed the column.
#[test]
fn counts_past_a_bigint_have_nullable_columns() {
    let tables = super::tables().into_iter().chain(super::super::column_storage::tables());
    let mut seen = Vec::new();
    for table in tables {
        for column in table.columns() {
            if ["ROW_COUNT", "SEARCHES", "ENTRIES_READ"].contains(&column.name.as_str()) {
                seen.push((table.name(), column.name.clone(), column.not_null));
            }
        }
    }
    let nullable = |table: &'static str, column: &str| (table, column.to_owned(), false);
    let want = [
        nullable("TABLE_STATISTICS", "ROW_COUNT"),
        nullable("INDEX_STATISTICS", "SEARCHES"),
        nullable("INDEX_STATISTICS", "ENTRIES_READ"),
        nullable("COLUMN_STORAGE", "ROW_COUNT"),
    ];
    assert_eq!(seen, want);
}
