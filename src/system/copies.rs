//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.DATABASE_COPIES
//! (RULES.md D1543), an object "associated with INFORMATION_SCHEMA" this
//! implementation adds. It shows each copy relation the database is in, as
//! a copy of its parent and as the parent of each copy branched from it,
//! read from the store its files are kept on. A database on no store is
//! in none. Only the database's owner, and a holder of OPERATOR, sees its
//! rows.

use std::sync::Arc;

use super::{Seen, SystemTable, count, counted, cut_at, text, text_column};
use crate::catalog::ColumnDesc;
use crate::db::backup::Backups as Kept;
use crate::error::Result;
use crate::storage::Row;
use crate::value::datetime::{Moment, utc_of_unix};
use crate::value::{DataType, Datetime, Value};

/// \[DESIGN\] The longest directory shown, cut there, as a location is.
const TEXT_LENGTH: u32 = 1024;
/// The digits of the seconds' fraction of a time shown.
const PRECISION: u8 = 6;
/// The length of YES and NO.
const YES_NO: u32 = 3;

/// \[EXTENSION\] INFORMATION_SCHEMA.DATABASE_COPIES.
pub(super) struct DatabaseCopies(pub(super) Arc<Kept>);

impl SystemTable for DatabaseCopies {
    fn name(&self) -> &'static str {
        "DATABASE_COPIES"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let made =
            ColumnDesc { data_type: DataType::Timestamp { precision: u32::from(PRECISION), zoned: true }, ..counted("CREATED", true) };
        vec![
            text_column(("PARENT_LOCATION", TEXT_LENGTH), true),
            text_column(("COPY_LOCATION", TEXT_LENGTH), true),
            counted("CHECKPOINT_POSITION", true),
            counted("BRANCH_POSITION", true),
            counted("TIMELINE", true),
            made,
            text_column(("SETTLED", YES_NO), true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        // The owner's, and [EXTENSION] a holder's of OPERATOR, which makes
        // and drops them (RULES.md D3008).
        if !seen.operates() {
            return Ok(Vec::new());
        }
        let made = |micros: i64| {
            Value::Datetime(Datetime { moment: Moment::Timestamp, utc: utc_of_unix(micros), zone: 0, zoned: true, precision: PRECISION })
        };
        Ok(self
            .0
            .copy_entries()?
            .into_iter()
            .map(|c| {
                vec![
                    cut_at(&c.parent.display().to_string(), TEXT_LENGTH),
                    cut_at(&c.copy.display().to_string(), TEXT_LENGTH),
                    count(c.checkpoint.0),
                    count(c.branch.0),
                    count(c.timeline),
                    made(c.made),
                    text(if c.settled { "YES" } else { "NO" }),
                ]
            })
            .collect())
    }
}
