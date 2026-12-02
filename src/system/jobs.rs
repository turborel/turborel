//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.JOBS shows
//! each job of the database's background work (RULES.md D55). It is an
//! object "associated with INFORMATION_SCHEMA" this implementation adds. A
//! row gives the job's label, whether it is idle, due or running, whether
//! a thread of its own runs it, how often it ran and was restarted after a
//! panic, and its last error. As with MEMORY_RESERVATIONS, only the
//! database's owner, and a user granted the role MONITOR the owner created
//! (`Seen::may_monitor`, RULES.md D2482), see the rows. A monitor's
//! LAST_ERROR is the error's SQLCODE and SQLSTATE alone.

use super::{Seen, SystemTable, count, counted, cut_at, text, text_column, yes};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;
use crate::value::Value;

/// \[DESIGN\] The longest label shown.
const LABEL_LENGTH: u32 = 128;
/// \[DESIGN\] The longest error shown, cut there.
const ERROR_LENGTH: u32 = 1024;

/// \[EXTENSION\] INFORMATION_SCHEMA.JOBS.
pub(super) struct Jobs;

impl SystemTable for Jobs {
    fn name(&self) -> &'static str {
        "JOBS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text_column(("LABEL", LABEL_LENGTH), true),
            text_column(("STATE", 7), true),
            text_column(("THREADED", 3), true),
            counted("RUNS", true),
            counted("RESTARTS", true),
            text_column(("LAST_ERROR", ERROR_LENGTH), false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.may_monitor() {
            return Ok(Vec::new());
        }
        let whole = seen.is_owner();
        Ok(seen
            .state
            .jobs
            .infos()
            .into_iter()
            .map(|t| {
                vec![
                    text(t.label),
                    text(t.state.word()),
                    yes(t.threaded),
                    count(t.runs),
                    count(t.restarts),
                    t.last_error.map_or(Value::Null, |e| cut_at(&told(&e, whole), ERROR_LENGTH)),
                ]
            })
            .collect())
    }
}

/// \[DESIGN\] `e` as LAST_ERROR shows it, whole if `whole`, as to the
/// owner. To a monitor it is its SQLCODE and SQLSTATE alone, as its message
/// may name a path or an address of the node (RULES.md D2482).
fn told(e: &crate::error::SqlError, whole: bool) -> String {
    if whole { e.to_string() } else { format!("SQLCODE {} (SQLSTATE {})", e.sqlcode(), e.sqlstate()) }
}
