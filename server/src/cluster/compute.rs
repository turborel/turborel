//! \[EXTENSION\] A compute node (RULES.md D3107). It writes one range and
//! keeps no state of its own: every file it writes is in memory, over the
//! page nodes' objects, and its log is the log service's.
//!
//! It starts so. It claims the range's log, which fences the writer
//! before it, so that writer appends nothing more. It pins the newest
//! checkpoint a page node keeps, and opens the range's database from it to
//! follow (`cluster/pages_target.rs`), then follows the log through its
//! claim. The database is then promoted, writing to the log service, and
//! serves. So a compute node is started, stopped or replaced with no data
//! moved, and a range's writer moves by starting another.
//!
//! A sync of the log that fails leaves the database taking no change
//! (RULES.md D25), as when the log nodes changed their primary while a
//! commit waited, which is then in doubt. A watch sees it. If the claim in
//! force is still the node's, it claims again, opens the database again in
//! place and follows the log through the new claim, and serves again, as a
//! replica's driver does (RULES.md D57). If another writer claimed the
//! range since, the node stops, as the range is that writer's.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::{Lsn, ReplicaId};

use super::client::LogClient;
use super::pages::range_path;
use super::pages_target::PagesTarget;
use super::service_log::{ServiceLog, ServiceLogs};
use crate::replication::{Ask, Asking, client_tls};

/// \[DESIGN\] The bytes of records a compute node follows at once.
const FOLLOW_BYTES: u32 = 4 << 20;

/// \[EXTENSION\] How a compute node is made.
pub struct ComputeConfig {
    /// The range it writes.
    pub range: u64,
    /// The log nodes, by number.
    pub log_nodes: BTreeMap<ReplicaId, String>,
    /// The page nodes' addresses.
    pub page_nodes: Vec<String>,
    /// The address its claim tells clients.
    pub address: String,
    /// The time between its ticks.
    pub tick: Duration,
    /// How long it waits for most log nodes to answer, a commit's sync
    /// among them, before it fails, a commit then in doubt.
    pub log_wait: Duration,
    /// How long it waits for the log and page nodes as it starts.
    pub patience: Duration,
    /// The bytes of its store's cache.
    pub cache_bytes: usize,
}

/// \[EXTENSION\] A compute node started.
pub struct ComputeNode {
    log: Arc<ServiceLog>,
    stopping: Arc<AtomicBool>,
    watch: Mutex<Option<JoinHandle<()>>>,
}

/// What a compute node writes as and to.
struct Writer {
    db: Database,
    log: Arc<ServiceLog>,
    nonce: u64,
    address: String,
}

/// An error of the compute node's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3107: {why}"))
}

/// `attempt`'s outcome once it succeeds, tried every `tick` until
/// `patience` is spent.
fn patiently<T>((patience, tick): (Duration, Duration), mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    let began = Instant::now();
    loop {
        let e = match attempt() {
            Ok(done) => return Ok(done),
            Err(e) => e,
        };
        if began.elapsed() >= patience {
            return Err(e);
        }
        std::thread::sleep(tick);
    }
}

impl ComputeNode {
    /// \[EXTENSION\] Opens `db`, not yet opened, as range `config.range`'s
    /// writer, as the module's documentation tells, and watches it.
    ///
    /// # Errors
    ///
    /// As the log nodes or page nodes fail to answer within its patience,
    /// or the database fails to open, follow or be promoted.
    pub fn start(db: &Database, config: &ComputeConfig) -> Result<ComputeNode> {
        let tls = client_tls(db)?;
        let wait = config.tick.saturating_mul(100);
        let client = Arc::new(LogClient::new(config.range, &config.log_nodes, tls.as_ref(), (config.log_wait, config.tick)));
        let asked = |address: &String| -> Arc<dyn Ask> { Arc::new(Asking::new(address.clone(), tls.clone(), wait)) };
        let pages: Vec<Arc<dyn Ask>> = config.page_nodes.iter().map(asked).collect();
        ComputeNode::start_over(db, config, (client, pages))
    }

    /// \[EXTENSION\] Starts as `start` does, over the log service's client
    /// `client` and the page nodes `pages`, as a simulator gives them.
    ///
    /// # Errors
    ///
    /// As `start`'s.
    pub fn start_over(db: &Database, config: &ComputeConfig, (client, pages): (Arc<LogClient>, Vec<Arc<dyn Ask>>)) -> Result<ComputeNode> {
        let log = Arc::new(ServiceLog::new(Arc::clone(&client)));
        let timing = (config.patience, config.tick);
        patiently(timing, || {
            client.status().and_then(|s| if s.known { Ok(()) } else { Err(refused("the range is made by no log node yet")) })
        })?;
        let writer = Writer { db: db.clone(), log, nonce: turborel_replication::nonce(), address: config.address.clone() };
        // Asked again until a primary takes it, as the log nodes may be
        // choosing one; a claim taken twice is the node's own both times.
        patiently(timing, || writer.log.claim(writer.nonce, &writer.address))?;
        let (manifest, _) = patiently(timing, || PagesTarget::pin(config.range, &pages))?;
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let target = Arc::new(PagesTarget::new(config.range, pages, manifest, (config.tick.saturating_mul(100), config.tick)));
        let options = StoreOptions { cache_bytes: config.cache_bytes, local, budget: None };
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(target, options)?);
        db.set_log_storage(Box::new(ServiceLogs(Arc::clone(&writer.log))))?;
        let holds = db.open_following(&fs, &range_path(config.range), &OpenOptions::default())?;
        writer.serve_from(holds)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let (watching, tick, kept) = (Arc::clone(&stopping), config.tick, Arc::clone(&writer.log));
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let watch = turborel::threads::builder(format!("turborel-compute-{}", config.range))
            .spawn(move || writer.watch(&watching, tick))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3107: no thread for the watch: {e}")))?;
        Ok(ComputeNode { log: kept, stopping, watch: Mutex::new(Some(watch)) })
    }

    /// \[EXTENSION\] The claim it writes under.
    pub fn epoch(&self) -> u64 {
        self.log.epoch()
    }

    /// \[EXTENSION\] Stops its watch. The database is deposed by its
    /// close, as a replica's is.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(watch) = self.watch.lock().unwrap_or_else(PoisonError::into_inner).take() {
            // A watch that panicked has nothing more to stop.
            let _ended = watch.join();
        }
    }
}

impl Writer {
    /// Follows the log from past `holds` through the node's claim, and
    /// promotes the database to write.
    fn serve_from(&self, holds: Lsn) -> Result<()> {
        let mut next = Lsn(holds.0.saturating_add(1));
        loop {
            let (committed, records) = self.log.client().read(next, FOLLOW_BYTES)?;
            let Some(&(last, _)) = records.last() else { break };
            Standby::replay(&self.db, &mut records.into_iter().map(Ok))?;
            next = Lsn(last.0.saturating_add(1));
            if next > committed {
                break;
            }
        }
        let log: Arc<dyn turborel::log::Log> = Arc::<ServiceLog>::clone(&self.log);
        Standby::promote(&self.db, log)
    }

    /// Watches the database every `tick` until `stopping`, serving again
    /// after its log failed, as the module's documentation tells.
    fn watch(&self, stopping: &AtomicBool, tick: Duration) {
        while !stopping.load(Ordering::Acquire) {
            std::thread::sleep(tick);
            let Some(why) = self.db.log_failure() else { continue };
            let Err(e) = self.serve_again() else { continue };
            if e.code == Code::Api {
                // Another writer holds the range now, or the database is
                // gone: the node stops.
                let _stopped = self.db.stop_node(&format!("{}; then {}", why.msg, e.msg));
                return;
            }
            self.db.tell(&turborel::diagnostics::Event::Failed(e));
        }
    }

    /// Serves again after the log failed, if the claim in force is still
    /// the node's.
    fn serve_again(&self) -> Result<()> {
        let status = self.log.client().status()?;
        // A claim of its own whose answer was lost is its own still.
        if status.nonce != self.nonce {
            return Err(refused(&format!(
                "range {} was claimed by {} since, so it is that writer's",
                self.log.client().group(),
                status.leader
            )));
        }
        Standby::depose(&self.db)?;
        self.log.forget();
        self.log.claim(self.nonce, &self.address)?;
        let holds = Standby::reopen(&self.db)?;
        self.serve_from(holds)
    }
}
