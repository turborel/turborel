//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.STATEMENT_LATENCY
//! (RULES.md D2544) gives each statement of STATEMENT_STATISTICS, by its
//! user and STATEMENT_ID, its calls by the bucket of their latency. A row
//! is a bucket that holds a call, with its bounds in microseconds, so a
//! reader sums the rows of several servers by their bounds, or takes one
//! read from a later one, as no percentile can be. A bucket of no call has
//! no row and holds 0. The bounds are fixed (`txn::BUCKETS`). The calls of
//! a bucket count those at least its LOWER_MICROS and under its
//! UPPER_MICROS, which is the null value of the last bucket, of no bound.
//!
//! Its rows are seen as STATEMENT_STATISTICS's are, every one by every
//! user, as they show no text.

use super::super::{Seen, SystemTable, counted, identifier, text, text_column};
use super::{KEY_DIGITS, hex_key, maybe};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;
use crate::txn::bucket_upper;

/// \[EXTENSION\] INFORMATION_SCHEMA.STATEMENT_LATENCY.
pub(in crate::system) struct StatementLatency;

impl SystemTable for StatementLatency {
    fn name(&self) -> &'static str {
        "STATEMENT_LATENCY"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            identifier("USER_NAME", true),
            text_column(("STATEMENT_ID", KEY_DIGITS), true),
            counted("BUCKET", true),
            counted("LOWER_MICROS", true),
            counted("UPPER_MICROS", false),
            counted("CALLS", false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let all = seen.state.ran.statements.all();
        let mut rows: Vec<(u64, &str, Row)> = Vec::new();
        for t in all.iter() {
            for (b, &calls) in t.latency.iter().enumerate().filter(|(_, n)| **n > 0) {
                let lower = b.checked_sub(1).and_then(bucket_upper).unwrap_or(0);
                let bucket = maybe(u64::try_from(b).ok());
                let row =
                    vec![text(&t.user), hex_key(t.text.key()), bucket, maybe(Some(lower)), maybe(bucket_upper(b)), maybe(Some(calls))];
                rows.push((t.text.key(), &t.user, row));
            }
        }
        // Each statement's buckets are in order already, and the sort keeps them so.
        rows.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        Ok(rows.into_iter().map(|(_, _, r)| r).collect())
    }
}
