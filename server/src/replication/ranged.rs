//! \[EXTENSION\] The spreader of a cluster range's writer (RULES.md D3741).
//! Its members are the range's followers, as the writer last learned them
//! from the log nodes (`cluster/client/followed.rs`), each by the address
//! where it takes a part's links. A follower keeps the number it was first
//! given while the writer runs, so a part's member is the same follower
//! each time it is named. A part's link is opened to a follower's hub as a
//! member's is to a replica (`replication/parts.rs`): secured by the
//! member TLS of REPLICATION.TLS, it begins with the parts' hello and an
//! offer naming the range, answered by the follower's own and the threads
//! it states, and then carries the part's messages both ways.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use rustls::pki_types::ServerName;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::parts::{Member, PartLink, Spreader};
use turborel_replication::{Capabilities, ReplicaId};

use super::member_tls::Security;
use super::net::hello::{self, Offer};
use super::net::{host_and_port, write_frame};
use super::parts::{self, Serving, Timing};

/// \[EXTENSION\] The spreader of a range's writer over its followers.
pub struct RangeParts {
    range: u64,
    runtime: Handle,
    security: Option<Security>,
    timing: Timing,
    serving: Arc<Serving>,
    /// The followers offered now, by number, each its address and the
    /// threads it stated as its last link opened.
    offered: Mutex<BTreeMap<u32, (String, Option<u32>)>>,
    /// The number each follower was given, by address.
    numbers: Mutex<BTreeMap<String, u32>>,
}

/// The error of a part's link to a follower lost (SQLCODE -919).
fn lost(why: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3741: a part's link to a follower was lost: {why}"))
        .with_state(SqlState::CONNECTION_FAILURE)
}

impl RangeParts {
    /// \[EXTENSION\] The spreader of `db`, the writer of `range`, its
    /// links secured as `db`'s settings say, run on `runtime`, kept alive
    /// as a node ticking every `tick` keeps them. What its links hold of
    /// messages not yet whole is counted in `db`'s budget (RULES.md D3309).
    ///
    /// # Errors
    ///
    /// As the member TLS's files cannot be read, or the budget is past its
    /// limit.
    pub fn new(db: &Database, range: u64, runtime: &Handle, tick: std::time::Duration) -> Result<RangeParts> {
        let serving = Arc::new(Serving::default());
        serving.count_in(&db.memory_budget()?)?;
        serving.bound_links(super::link_bytes(db));
        let (offered, numbers) = (Mutex::default(), Mutex::default());
        Ok(RangeParts { range, runtime: runtime.clone(), security: Security::of(db)?, timing: Timing::of(tick), serving, offered, numbers })
    }

    /// \[EXTENSION\] Offers the followers at `addresses` from now on, each
    /// keeping the number it was given.
    pub fn offer(&self, addresses: &[String]) {
        let mut numbers = self.numbers.lock().unwrap_or_else(PoisonError::into_inner);
        let mut offered = self.offered.lock().unwrap_or_else(PoisonError::into_inner);
        let stated: BTreeMap<String, Option<u32>> = offered.values().cloned().collect();
        offered.clear();
        for address in addresses {
            let next = u32::try_from(numbers.len()).unwrap_or(u32::MAX).saturating_add(1);
            let number = *numbers.entry(address.clone()).or_insert(next);
            offered.insert(number, (address.clone(), stated.get(address).copied().flatten()));
        }
    }

    /// \[EXTENSION\] Stops: every part's link ends, and the parts asked
    /// read their morsels themselves.
    pub fn stop(&self) {
        self.serving.stop(std::time::Duration::ZERO);
    }

    /// A connection to the follower at `address`, its hello and offer
    /// written and answered, with what it speaks and the threads it
    /// stated.
    async fn connect(
        &self,
        address: &str,
        to: ReplicaId,
    ) -> std::result::Result<(Box<dyn super::net::Stream>, Capabilities, Option<u32>), String> {
        let (host, port) = host_and_port(address).map_err(|e| e.to_string())?;
        let tcp = TcpStream::connect((host.as_str(), port)).await.map_err(|e| format!("{address}: {e}"))?;
        tcp.set_nodelay(true).map_err(|e| format!("{address}: {e}"))?;
        let mut stream: Box<dyn super::net::Stream> = match &self.security {
            Some(security) => {
                let name = ServerName::try_from(host).map_err(|e| format!("{address}: {e}"))?;
                Box::new(security.connector().connect(name, tcp).await.map_err(|e| format!("{address}: TLS failed: {e}"))?)
            }
            None => Box::new(tcp),
        };
        // The writer serves no part, so it states no threads.
        let ours = Offer { offers: Capabilities::built(), group: self.range, threads: None };
        stream.write_all(&hello::hello(*parts::HELLO, ReplicaId(0))).await.map_err(|e| format!("{address}: {e}"))?;
        write_frame(&mut stream, &ours.frame()).await.map_err(|e| format!("{address}: {e}"))?;
        let answered = hello::answered(&mut stream, ours, (to, self.timing.lost())).await.map_err(|why| format!("{address}: {why}"))?;
        let (spoken, stated) = answered.ok_or_else(|| format!("{address}: no answer to the offer"))?;
        Ok((stream, spoken, stated))
    }
}

impl Spreader for RangeParts {
    fn members(&self) -> Vec<Member> {
        let offered = self.offered.lock().unwrap_or_else(PoisonError::into_inner);
        offered.iter().map(|(&id, (_, threads))| Member { id, threads: *threads }).collect()
    }

    fn open(&self, member: Member) -> Result<Box<dyn PartLink>> {
        let address = self.offered.lock().unwrap_or_else(PoisonError::into_inner).get(&member.id).map(|(a, _)| a.clone());
        let address = address.ok_or_else(|| lost(&format!("follower {} is offered no more", member.id)))?;
        let wait = self.timing.lost();
        // A follower cut off may take the connection and never answer it,
        // so it is given up as a silent link is.
        let connected = self.runtime.block_on(async { tokio::time::timeout(wait, self.connect(&address, ReplicaId(member.id))).await });
        let (stream, spoken, stated) = connected.map_err(|_| lost(&format!("nothing heard for {wait:?}")))?.map_err(|why| lost(&why))?;
        if let Some((_, threads)) = self.offered.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&member.id) {
            *threads = stated;
        }
        Ok(parts::link(stream, (&self.runtime, self.timing), Arc::clone(&self.serving), spoken))
    }
}
