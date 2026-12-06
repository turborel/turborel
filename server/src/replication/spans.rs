//! \[EXTENSION\] The range links between the compute nodes of a spanning
//! database (RULES.md D3788). A node running a transaction over ranges
//! opens a link to the writer of each other range it touches, one link a
//! branch, at the link address the writer's claim names
//! (`LogClient::status`), which is the writer's CLUSTER.LISTEN. The writer
//! takes it at its hub (`net/hub.rs`), secured by the member TLS as every
//! link of the cluster, and taken only if the certificates at both ends
//! bind the range asked (RULES.md D3590).
//!
//! A link begins with a hello naming this protocol and its version and
//! the asking node's range, then the range asked, a u64, little-endian.
//! It then carries the core's messages of the branch
//! (`turborel::span::wire`) each way, kept alive and given up as a part's
//! link is (`parts.rs`), long ones in pieces. The writer serves the branch
//! on a blocking thread (`Database::serve_branch`). The node is the
//! database's `Ranger`, which keeps its hybrid clock and what it learned
//! of the ranges' bounds.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::Result;
use turborel::span::{BranchLink, Hybrid, RangeMap, Ranger};
use turborel_replication::ReplicaId;

use super::net::host_and_port;
use super::parts::{Serving, Timing, Wire, lost};
use crate::cluster::client::LogClient;
use crate::cluster::roles::Admission;

/// \[EXTENSION\] What a range link begins with, the name of this protocol
/// and its version, before the asking node's range.
pub(super) const HELLO: &[u8; 8] = b"TBSPAN\0\x01";

/// \[EXTENSION\] The ranges of a compute node of a spanning database, as
/// its database's `Ranger` and as the server of the branches other nodes
/// open on its range.
pub struct Spanning {
    db: Database,
    own: u64,
    log_nodes: BTreeMap<ReplicaId, String>,
    tls: Option<Arc<ClientConfig>>,
    /// How long a writer's log nodes are waited for, and the tick.
    waits: (Duration, Duration),
    runtime: Handle,
    timing: Timing,
    serving: Arc<Serving>,
    clock: Hybrid,
    map: RwLock<Arc<RangeMap>>,
}

impl Spanning {
    /// \[EXTENSION\] The ranges of the compute node of `db`, writing range
    /// `own`, finding other writers through `log_nodes` over `tls`, waiting
    /// `waits` for them, its links run on `runtime`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `own` is past the ranges the hybrid clock tells
    /// apart (RULES.md D3779).
    pub fn new(
        db: &Database,
        own: u64,
        (log_nodes, tls): (&BTreeMap<ReplicaId, String>, Option<Arc<ClientConfig>>),
        waits: (Duration, Duration),
        runtime: &Handle,
    ) -> Result<Arc<Spanning>> {
        let timing = Timing::of(waits.1);
        let clock = Hybrid::new(own)?;
        let (map, serving) = (RwLock::new(Arc::new(RangeMap::default())), Arc::new(Serving::default()));
        let spanning = Spanning {
            db: db.clone(),
            own,
            log_nodes: log_nodes.clone(),
            tls,
            waits,
            runtime: runtime.clone(),
            timing,
            serving,
            clock,
            map,
        };
        Ok(Arc::new(spanning))
    }

    /// \[EXTENSION\] Takes the range link `stream` carries, its hello read,
    /// as `admission` allows, and serves its branch until it ends.
    ///
    /// # Errors
    ///
    /// Why it was refused: a range asked not this node's, or one a
    /// certificate does not bind, or an asker whose certificate names no
    /// compute node's role (RULES.md D3761).
    pub(super) async fn taken<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        self: Arc<Self>,
        mut stream: S,
        admission: &Admission,
    ) -> std::result::Result<(), String> {
        let mut asked = [0_u8; 8];
        stream.read_exact(&mut asked).await.map_err(|e| format!("a range link names no range: {e}"))?;
        let asked = u64::from_le_bytes(asked);
        if asked != self.own {
            return Err(format!("a range link asked range {asked} of the writer of range {}", self.own));
        }
        if let Some(why) = admission.span(asked) {
            return Err(format!("a range link of range {asked}: {why}"));
        }
        if !self.serving.begin() {
            return Ok(());
        }
        let wire = Wire::after(stream, (&Handle::current(), self.timing), Arc::clone(&self.serving), None).spanning();
        let served = tokio::task::spawn_blocking(move || {
            // A branch that fails to serve has told the node that opened
            // it, which ends its transaction.
            drop(self.db.serve_branch(&wire, &*self));
            drop(wire);
            self.serving.end();
        });
        served.await.map_err(|e| format!("a branch's thread ended: {e}"))
    }

    /// \[EXTENSION\] Ends every range link, and waits a view timeout at
    /// most for the branches served to end.
    pub fn stop(&self) {
        self.serving.stop(self.timing.lost());
    }

    /// A connection to the writer of `range` at `address`, its hello
    /// written.
    async fn connect(&self, address: &str, range: u64) -> std::result::Result<Box<dyn Linked>, String> {
        let (host, port) = host_and_port(address).map_err(|e| e.to_string())?;
        let stream = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(|e| format!("{address}: {e}"))?;
        stream.set_nodelay(true).map_err(|e| format!("{address}: {e}"))?;
        let mut stream: Box<dyn Linked> = match &self.tls {
            Some(tls) => {
                let name = ServerName::try_from(host.clone()).map_err(|e| format!("{address}: {e}"))?;
                let connector = tokio_rustls::TlsConnector::from(Arc::clone(tls));
                Box::new(connector.connect(name, stream).await.map_err(|e| format!("{address}: TLS failed: {e}"))?)
            }
            None => Box::new(stream),
        };
        let mut hello = HELLO.to_vec();
        hello.extend_from_slice(&u32::try_from(self.own).unwrap_or(u32::MAX).to_le_bytes());
        hello.extend_from_slice(&range.to_le_bytes());
        stream.write_all(&hello).await.map_err(|e| format!("{address}: {e}"))?;
        Ok(stream)
    }
}

/// A range link's stream, secured or not.
trait Linked: AsyncRead + AsyncWrite + Unpin + Send {}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Linked for S {}

/// The time since the epoch now, as the hybrid clock reads it.
fn since_epoch() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

impl Ranger for Spanning {
    fn own(&self) -> u64 {
        self.own
    }

    fn map(&self) -> Arc<RangeMap> {
        Arc::clone(&self.map.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Asks the range's log nodes where its writer takes range links, and
    /// connects there, given up as a silent link is.
    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>> {
        let client = LogClient::new(range, &self.log_nodes, self.tls.as_ref(), self.waits);
        let status = client.status()?;
        if status.link.is_empty() {
            return Err(lost(&format!("range {range} has no writer taking range links")));
        }
        let wait = self.timing.lost();
        let connected = self.runtime.block_on(async { tokio::time::timeout(wait, self.connect(&status.link, range)).await });
        let stream = connected.map_err(|_| lost(&format!("nothing heard for {wait:?}")))?.map_err(|why| lost(&why))?;
        Ok(Box::new(Wire::over(stream, (&self.runtime, self.timing), Arc::clone(&self.serving)).spanning()))
    }

    fn now(&self) -> u64 {
        self.clock.now(since_epoch())
    }

    fn saw(&self, at: u64) {
        self.clock.saw(at);
    }
}
