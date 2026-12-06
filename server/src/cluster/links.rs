//! \[EXTENSION\] The links a compute node or a follower asks its range's
//! log nodes and the page nodes by (RULES.md D3107, D3606). They are
//! secured by the member TLS of the database whose settings name them. A
//! node of several ranges makes each range's of its own database, whose
//! certificate binds every range it writes (RULES.md D4126), so each
//! range is asked for as the node, whatever its range's own database
//! holds.

use std::sync::Arc;

use turborel::db::Database;
use turborel::error::Result;

use super::client::LogClient;
use super::compute::ComputeConfig;
use crate::replication::{Ask, Asking, client_tls};

/// \[EXTENSION\] The client of a range's log nodes and the page nodes,
/// as a compute node or a follower asks them.
pub type Links = (Arc<LogClient>, Vec<Arc<dyn Ask>>);

/// \[EXTENSION\] The links of range `config.range` as `config` names them,
/// secured as `db`'s settings say.
///
/// # Errors
///
/// As the member TLS's files are taken.
pub fn links(db: &Database, config: &ComputeConfig) -> Result<Links> {
    let tls = client_tls(db)?;
    // A page node is waited for as long as most log nodes are
    // (CLUSTER.LOG_WAIT_MS, RULES.md D3923).
    let wait = config.log_wait;
    let client = Arc::new(
        LogClient::new(config.range, &config.log_nodes, tls.as_ref(), (config.log_wait, config.tick)).asking(config.request_bytes),
    );
    let asked = |address: &String| -> Arc<dyn Ask> { Arc::new(Asking::new(address.clone(), tls.clone(), wait)) };
    Ok((client, config.page_nodes.iter().map(asked).collect()))
}
