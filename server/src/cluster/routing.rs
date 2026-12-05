//! \[EXTENSION\] Where a session of a cluster's range is served (RULES.md
//! D3610). A client names the range in its Hello, and any node of the
//! cluster takes it. The compute node writing the range serves it. Every
//! other node, a log node, a page node, a follower or the writer of
//! another range, asks the log nodes for the range's claim, whose address
//! is where its writer takes clients (RULES.md D3105), and refuses the
//! connection with SQLSTATE 08T03, that address its detail, so the client
//! connects there.
//!
//! A session is sent on, never carried. Its user is proved by the range's
//! own database, which only the range's writer holds, and a node carrying
//! the session would hold the client's secret or its TLS channel, which
//! a mechanism bound to the channel refuses.

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};

use super::client::LogClient;
use super::{Role, log_nodes, log_wait, ranges, role, tick};
use crate::replication::client_tls;

/// A refusal of a connection naming `range` that no node serves now
/// (SQLSTATE 08004), which a client may try again.
fn rejected(why: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3610: {why}")).with_state(SqlState::CONNECTION_REJECTED)
}

/// \[EXTENSION\] Where `db`'s node sends a session of range `range`: none
/// if it writes the range itself, else the address of the writer whose
/// claim is in force.
///
/// # Errors
///
/// SQLCODE -919, SQLSTATE 08004, if the node is of no cluster, or the log
/// nodes know no writer of the range; as the log nodes fail to answer.
pub fn writer_of(db: &Database, range: u64) -> Result<Option<String>> {
    match role(db) {
        Role::None => return Err(rejected(&format!("the server is no node of a cluster, so it serves no range {range}"))),
        Role::Compute => {
            if ranges(db)? == [range] {
                return Ok(None);
            }
        }
        Role::Log | Role::Pages | Role::Follower => {}
    }
    let tls = client_tls(db)?;
    let client = LogClient::new(range, &log_nodes(db)?, tls.as_ref(), (log_wait(db), tick(db)));
    let status = client.status()?;
    if status.leader.is_empty() {
        return Err(rejected(&format!("range {range} has no writer now")));
    }
    Ok(Some(status.leader))
}

/// \[EXTENSION\] The refusal that sends a session of range `range` to its
/// writer at `address` (SQLSTATE 08T03), the address its detail.
pub fn elsewhere(range: u64, address: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3610: range {range} is written at {address}, so connect there"))
        .with_state(SqlState::RANGE_ELSEWHERE)
        .with_detail(address)
}
