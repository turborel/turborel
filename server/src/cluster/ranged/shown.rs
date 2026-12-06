//! \[EXTENSION\] What a node of several ranges shows of them on its own
//! database (RULES.md D3551, D3552, D4128), and the hub a follower of
//! several ranges takes their parts at (RULES.md D3741, D4127).
//!
//! Its CLUSTER_RANGES has a row of each range it writes, as the range's
//! own database shows it, and of each it let go as its node stopped, as it
//! stopped, so its operator sees a range fenced by another writer. A
//! follower's range shows a row once it took the range. Its CLUSTER_NODES
//! has each node its ranges know once, with every range of the node's it
//! is known to hold, a link to it shown as up if any range's is.
//!
//! A follower whose CLUSTER.LISTEN names an address takes every range's
//! parts at one hub there, which serves a part of a range by its group
//! from the database of that range, and no other request.

use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::Result;
use turborel_replication::service::{Answer, Refusal, Request};

use super::super::compute::Writer;
use super::super::shown::{Cluster, NodeRow, RangeRow};
use super::Ranged;
use crate::replication::{Hub, Serve, TcpTransport};

impl Ranged {
    /// What each range it writes, or let go as its node stopped, writes
    /// as.
    fn writers(&self) -> Vec<Arc<Writer>> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        held.values().chain(stopped.values()).filter_map(|h| h.node.writer().cloned()).collect()
    }
}

impl Cluster for Ranged {
    fn nodes(&self) -> Vec<NodeRow> {
        let mut rows: Vec<NodeRow> = Vec::new();
        for row in self.writers().iter().flat_map(|writer| writer.nodes()) {
            let same = rows.iter_mut().find(|r| r.kind == row.kind && r.address == row.address && r.is_self == row.is_self);
            match same {
                Some(known) => {
                    known.link = known.link.and(row.link);
                    known.ranges.extend(row.ranges);
                    known.ranges.sort_unstable();
                    known.ranges.dedup();
                }
                None => rows.push(row),
            }
        }
        rows
    }

    fn ranges(&self) -> Vec<RangeRow> {
        let mut rows: Vec<RangeRow> = self.writers().iter().flat_map(|writer| writer.ranges()).collect();
        rows.sort_by_key(|row| row.range);
        rows
    }
}

/// What a follower of several ranges' hub serves: a part of each range's
/// queries, and no request.
struct Parts(Weak<Ranged>);

impl Serve for Parts {
    fn answer(&self, request: &Request) -> Answer {
        Answer::Refused(Refusal::Failed(format!("a follower answers no request of range {}", request.group())))
    }

    fn transport(&self, _group: u64) -> Option<Arc<TcpTransport>> {
        None
    }

    fn parted(&self, group: u64) -> Option<Database> {
        let ranged = self.0.upgrade()?;
        let held = ranged.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.get(&group).map(|held| held.db.clone())
    }
}

/// The hub of the follower of `ranged`, of `home`, taking its ranges'
/// parts' links at `listen`, kept alive as a node ticking every `tick`
/// keeps them, on `runtime`.
pub(super) fn parts_hub(home: &Database, (listen, tick): (&str, Duration), ranged: &Arc<Ranged>, runtime: &Handle) -> Result<Arc<Hub>> {
    let serve: Arc<dyn Serve> = Arc::new(Parts(Arc::downgrade(ranged)));
    let hub = Arc::new(Hub::new(home, (listen.to_owned(), tick), serve)?.with_parts());
    hub.serve(runtime, home)?;
    Ok(hub)
}
