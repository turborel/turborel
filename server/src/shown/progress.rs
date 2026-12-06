//! \[EXTENSION\] INFORMATION_SCHEMA.STATEMENT_PROGRESS (RULES.md D2641,
//! D2645). It has a row for each node of each statement a connection's
//! session runs that counts its rows done, a scan, an index scan, an
//! index join or a sort, and for an index's build and a load. A row names
//! the connection, as CONNECTIONS does, the plan by its identifier, as
//! STATEMENT_STATISTICS does, and the node by its number in the plan. It
//! shows the rows done so far and the rows the planner estimated, null
//! where it made no estimate. A member of an older build tells no count,
//! and its rows done are null. A node of a part spread to the members of a
//! replica group has a row for each member that ran it too, beside its
//! own. \[EXTENSION\] A member's row shows too the microseconds from the
//! start of the node's feed of it to the last message the member sent, and
//! the bytes its messages held (RULES.md D3575). A member's part ended keeps
//! both as they were at its last message, so its row shows what it took
//! while the statement runs on. The node's own row shows them null. The rows are read from the counts the statement's threads keep,
//! with no lock they take, so reading them never stops a statement. A
//! statement ended leaves none.
//!
//! Who sees which rows is as CONNECTIONS. The database's owner and a
//! holder of MONITOR see every connection's, a holder of USER_ADMIN its
//! own and those of the users it manages (RULES.md D2747), and any other
//! user its own.

use std::sync::Arc;

use turborel::catalog::ColumnDesc;
use turborel::error::Result;
use turborel::exec::progress::Progress;
use turborel::storage::Row;
use turborel::system::{KEY_DIGITS, Seen, SystemTable, key_digits};
use turborel::txn::Stop;
use turborel::value::Value;

use super::activity::{time, time_column};
use super::{Shown, count, counted, counted_or_null, text};

/// \[DESIGN\] The longest NODE_KIND, a kind as the plan's identifier names
/// it, room for every one.
const KIND_LENGTH: u32 = 32;

/// \[EXTENSION\] INFORMATION_SCHEMA.STATEMENT_PROGRESS.
pub(crate) struct StatementProgress(pub(crate) Arc<Shown>);

impl SystemTable for StatementProgress {
    fn name(&self) -> &'static str {
        "STATEMENT_PROGRESS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            counted("CONNECTION_ID"),
            text("PLAN_ID", KEY_DIGITS, false),
            time_column("STATEMENT_BEGAN"),
            counted("NODE_ID"),
            text("NODE_KIND", KIND_LENGTH, true),
            counted_or_null("MEMBER_ID"),
            counted_or_null("ROWS_DONE"),
            counted_or_null("ROWS_ESTIMATED"),
            counted_or_null("ELAPSED_MICROS"),
            counted_or_null("BYTES_MOVED"),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let every = seen.may_monitor();
        let sessions: Vec<(u64, Arc<Stop>)> = self
            .0
            .locked()
            .iter()
            .filter(|(_, e)| every || e.user.as_deref().is_some_and(|u| u == seen.auth || seen.manages(u)))
            .filter_map(|(id, e)| Some((*id, Arc::clone(e.stop.as_ref()?))))
            .collect();
        Ok(sessions.iter().flat_map(|(id, stop)| stop.activity().progress().into_iter().map(|p| row(*id, &p))).collect())
    }
}

/// The row of `p`, a node's progress of connection `id`.
fn row(id: u64, p: &Progress) -> Row {
    let or_null = |n: Option<u64>| n.map_or(Value::Null, count);
    vec![
        count(id),
        p.plan.map_or(Value::Null, |plan| Value::Char(key_digits(plan).into())),
        time(p.began),
        count(u64::from(p.node)),
        Value::Char(p.kind.into()),
        or_null(p.member),
        or_null(p.rows),
        or_null(p.estimated),
        or_null(p.moved.map(|(micros, _)| micros)),
        or_null(p.moved.map(|(_, bytes)| bytes)),
    ]
}
