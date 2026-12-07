//! \[EXTENSION\] Where a session of a cluster's range is served (RULES.md
//! D3610). A client names the range in its Hello, and any node of the
//! cluster takes it. The node writing the range serves it, a compute node
//! or a standby follower that took the range. Whether a node writes it is
//! asked of its writer as it stands now, through its database's restorer
//! (`Database::written_range`), not of the role its settings started it
//! in, as a standby writes once it took its range and a compute node
//! fenced or restoring its range writes nothing (RULES.md D4100). Every
//! other node, a log node, a page node, a follower or the writer of
//! another range, asks the log nodes for the range's claim, whose address
//! is where its writer takes clients (RULES.md D3105), by STATUS, which a
//! node's certificate may ask of any range (RULES.md D3880), and refuses the
//! connection with SQLSTATE 08T03, that address its detail, so the client
//! connects there. A claim with no address, as a range restored in place
//! is claimed by, is refused with SQLSTATE 08004, which a client may try
//! again.
//!
//! A Hello that names no range is served by the node it reached, whatever
//! bounds its range keeps, as the node routes each row to the range that
//! holds its key (RULES.md D3619).
//!
//! A session is sent on, never carried. Its user is proved by the range's
//! own database, which only the range's writer holds, and a node carrying
//! the session would hold the client's secret or its TLS channel, which
//! a mechanism bound to the channel refuses.

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};

use super::client::LogClient;
use super::{Role, log_nodes, log_wait, request_bytes, role, tick};
use crate::replication::client_tls;

pub use super::ranged::range_database;

/// A refusal of a connection naming `range` that no node serves now
/// (SQLSTATE 08004), which a client may try again.
fn rejected(why: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3610: {why}")).with_state(SqlState::CONNECTION_REJECTED)
}

/// \[EXTENSION\] Where `db`'s node sends a session of range `range`: none
/// if it writes the range itself now, as its writer tells (RULES.md D4100),
/// else the address of the writer whose claim is in force.
///
/// # Errors
///
/// SQLCODE -919, SQLSTATE 08004, if the node is of no cluster, or the log
/// nodes know no writer of the range; as the log nodes fail to answer.
pub fn writer_of(db: &Database, range: u64) -> Result<Option<String>> {
    // [EXTENSION] RULES.md D4100. The node's writer as it stands now says
    // whether it writes the range, whatever role it started in.
    if db.written_range() == Some(range) {
        return Ok(None);
    }
    if role(db) == Role::None {
        return Err(rejected(&format!("the server is no node of a cluster, so it serves no range {range}")));
    }
    let tls = client_tls(db)?;
    let client = LogClient::new(range, &log_nodes(db)?, tls.as_ref(), (log_wait(db), tick(db))).asking(request_bytes(db));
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
