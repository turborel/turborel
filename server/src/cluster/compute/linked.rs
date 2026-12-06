//! \[EXTENSION\] A compute node's range links (RULES.md D3788). A node
//! whose CLUSTER.LISTEN names an address listens there for the branches
//! the other writers of its spanning database open on its range, and its
//! claim tells that address, so they find it as a client finds a writer.
//! It listens before it claims, so a link asked as soon as the claim is
//! seen finds it. Its database is given the node's ranges, through which
//! its own statements reach the other ranges. A standby follower that
//! takes its range takes them so too before it claims, at the hub it
//! takes parts at, or listening at CLUSTER.LISTEN anew if it has none.

use std::sync::Arc;

use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::Result;
use turborel_replication::service::{Answer, Refusal, Request};

use super::ComputeConfig;
use crate::replication::{Hub, Serve, Spanning, TcpTransport, client_tls};

/// \[EXTENSION\] A compute node's range links, listened for.
pub struct Links {
    hub: Arc<Hub>,
    spanning: Arc<Spanning>,
}

/// What a compute node's hub serves of the log service: nothing, as it
/// holds no group.
struct NoGroups;

impl Serve for NoGroups {
    fn answer(&self, _request: &Request) -> Answer {
        Answer::Refused(Refusal::NoGroup)
    }

    fn transport(&self, _group: u64) -> Option<Arc<TcpTransport>> {
        None
    }
}

impl Links {
    /// \[EXTENSION\] The range links of the compute node `config` makes of
    /// `db`, listened for on `runtime`, and `db` given its ranges. None if
    /// it takes none, its link address empty.
    ///
    /// # Errors
    ///
    /// As the member TLS's files are taken, or its address cannot be
    /// listened at.
    pub fn listen(db: &Database, config: &ComputeConfig, runtime: &Handle) -> Result<Option<Links>> {
        if config.link.is_empty() {
            return Ok(None);
        }
        let hub = Arc::new(Hub::new(db, (config.link.clone(), config.tick), Arc::new(NoGroups))?);
        hub.serve(runtime, db)?;
        Links::on_hub(db, config, hub, runtime).map(Some)
    }

    /// \[EXTENSION\] The range links of the compute node `config` makes of
    /// `db`, taken at `hub`, which listens already, as a standby follower
    /// that takes its range takes them at the hub it took parts at, and
    /// `db` given its ranges.
    ///
    /// # Errors
    ///
    /// As the member TLS's files are taken.
    pub fn on_hub(db: &Database, config: &ComputeConfig, hub: Arc<Hub>, runtime: &Handle) -> Result<Links> {
        let tls = client_tls(db)?;
        let spanning = Spanning::new(db, config.range, (&config.log_nodes, tls), (config.log_wait, config.tick), runtime)?;
        hub.take_spans(Arc::clone(&spanning));
        let ranger: Arc<dyn turborel::span::Ranger> = Arc::<Spanning>::clone(&spanning);
        db.set_ranger(Some(ranger))?;
        Ok(Links { hub, spanning })
    }

    /// \[EXTENSION\] Stops listening, every link ended.
    pub fn stop(&self) {
        self.hub.stop();
        self.spanning.stop();
    }
}
