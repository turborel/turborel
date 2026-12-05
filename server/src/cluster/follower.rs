//! \[EXTENSION\] A follower (RULES.md D3606). It serves one range's reads
//! and keeps no state of its own, as a compute node keeps none. It pins the
//! newest checkpoint a page node keeps and opens the range's database from
//! it to follow (`cluster/pages_target.rs`), its log the log service's, as
//! a compute node does before it claims. It never claims, so it fences no
//! writer, and its database stays following, refusing every change as a
//! replica not serving as primary refuses one (SQLSTATE 25000).
//!
//! As it starts it replays the log through where the group tells it
//! committed, so a client that meets it reads every commit answered
//! before it started. Then a watch replays what the group commits, once
//! every tick, so its reads trail the writer's commits by about a tick.
//! A read of the log that fails is tried again at the next tick, as a log
//! node lost and replaced leaves it for a while. If every log node answers
//! that it holds the range no more, the range was dropped, and the
//! follower stops (RULES.md D3605).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::Lsn;

use super::client::LogClient;
use super::clock::{Clock, wall};
use super::compute::{ComputeConfig, dropped, patiently};
use super::follow;
use super::pages::range_path;
use super::pages_target::PagesTarget;
use super::service_log::{ServiceLog, ServiceLogs};
use crate::replication::{Ask, Asking, client_tls};

/// \[DESIGN\] The bytes of records a follower replays at once.
const FOLLOW_BYTES: u32 = 4 << 20;

/// \[EXTENSION\] A follower started.
pub struct FollowerNode {
    follower: Arc<Follower>,
    stopping: Arc<AtomicBool>,
    watch: Mutex<Option<JoinHandle<()>>>,
}

/// What a follower follows.
struct Follower {
    db: Database,
    client: Arc<LogClient>,
    /// Through where it replayed the log.
    replayed: AtomicU64,
}

/// An error of the follower's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3606: {why}"))
}

impl FollowerNode {
    /// \[EXTENSION\] Opens `db`, not yet opened, as a follower of range
    /// `config.range`, as the module's documentation tells, and watches
    /// it. The config's address is unused, as a follower claims nothing.
    ///
    /// # Errors
    ///
    /// As the log nodes or page nodes fail to answer within its patience,
    /// or the database fails to open or follow.
    pub fn start(db: &Database, config: &ComputeConfig) -> Result<FollowerNode> {
        let tls = client_tls(db)?;
        let wait = config.tick.saturating_mul(100);
        let client = Arc::new(LogClient::new(config.range, &config.log_nodes, tls.as_ref(), (config.log_wait, config.tick)));
        let asked = |address: &String| -> Arc<dyn Ask> { Arc::new(Asking::new(address.clone(), tls.clone(), wait)) };
        let pages: Vec<Arc<dyn Ask>> = config.page_nodes.iter().map(asked).collect();
        FollowerNode::start_over(db, config, (client, pages))
    }

    /// \[EXTENSION\] Starts as `start` does, over the log service's client
    /// `client` and the page nodes `pages`.
    ///
    /// # Errors
    ///
    /// As `start`'s.
    pub fn start_over(db: &Database, config: &ComputeConfig, (client, pages): (Arc<LogClient>, Vec<Arc<dyn Ask>>)) -> Result<FollowerNode> {
        let follower = Arc::new(Follower::open(db, config, (client, pages), &wall())?);
        let stopping = Arc::new(AtomicBool::new(false));
        let (watching, tick, watcher) = (Arc::clone(&stopping), config.tick, Arc::clone(&follower));
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let watch = turborel::threads::builder(format!("turborel-follower-{}", config.range))
            .spawn(move || watcher.watch(&watching, tick))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3606: no thread for the watch: {e}")))?;
        Ok(FollowerNode { follower, stopping, watch: Mutex::new(Some(watch)) })
    }

    /// \[EXTENSION\] Through where it replayed the range's log.
    pub fn replayed(&self) -> Lsn {
        Lsn(self.follower.replayed.load(Ordering::Acquire))
    }

    /// \[EXTENSION\] Stops its watch. The database is closed by its node.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(watch) = self.watch.lock().unwrap_or_else(PoisonError::into_inner).take() {
            // A watch that panicked has nothing more to stop.
            let _ended = watch.join();
        }
    }
}

impl Follower {
    /// Opens `db` as range `config.range`'s follower over `client` and
    /// `pages`, waiting by `clock`, and replays the log through where the
    /// group tells it committed.
    fn open(
        db: &Database,
        config: &ComputeConfig,
        (client, pages): (Arc<LogClient>, Vec<Arc<dyn Ask>>),
        clock: &Arc<dyn Clock>,
    ) -> Result<Follower> {
        let timing = (config.patience, config.tick);
        patiently(&**clock, timing, || {
            client.status().and_then(|s| if s.known { Ok(()) } else { Err(refused("the range is made by no log node yet")) })
        })?;
        let (manifest, _) = patiently(&**clock, timing, || PagesTarget::pin(config.range, &pages))?;
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let wait = (config.tick.saturating_mul(100), config.tick);
        let target = Arc::new(PagesTarget::new(config.range, pages, manifest, wait).timed(Arc::clone(clock)));
        let options = StoreOptions { cache_bytes: config.cache_bytes, local, budget: None };
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(target, options)?);
        db.set_log_storage(Box::new(ServiceLogs(Arc::new(ServiceLog::new(Arc::clone(&client))))))?;
        let holds = db.open_following(&fs, &range_path(config.range), &OpenOptions::default())?;
        let committed = client.status()?.committed;
        let follower = Follower { db: db.clone(), client, replayed: AtomicU64::new(holds.0) };
        let read = |next: Lsn| follower.client.read(next, FOLLOW_BYTES);
        let replay = |records: Vec<(Lsn, Vec<u8>)>| follower.replay(records);
        follow::caught_up((committed, Lsn(holds.0.saturating_add(1))), (&**clock, config.patience, config.tick), read, replay)?;
        Ok(follower)
    }

    /// Replays `records`, the next of the log.
    fn replay(&self, records: Vec<(Lsn, Vec<u8>)>) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let last = Standby::replay(&self.db, &mut records.into_iter().map(Ok))?;
        self.replayed.fetch_max(last.0, Ordering::AcqRel);
        Ok(())
    }

    /// Replays what the group commits every `tick` until `stopping`, as
    /// the module's documentation tells.
    fn watch(&self, stopping: &AtomicBool, tick: Duration) {
        while !stopping.load(Ordering::Acquire) {
            std::thread::sleep(tick);
            if !self.watch_once() {
                return;
            }
        }
    }

    /// Replays the records committed past those replayed. Whether the
    /// follower goes on: it stops once the range was dropped.
    fn watch_once(&self) -> bool {
        let from = Lsn(self.replayed.load(Ordering::Acquire).saturating_add(1));
        let Err(e) = self.client.read(from, FOLLOW_BYTES).and_then(|(_, records)| self.replay(records)) else { return true };
        if self.client.held_by_none() {
            let _stopped = self.db.stop_node(&dropped(self.client.group()).msg);
            return false;
        }
        self.db.tell(&turborel::diagnostics::Event::Failed(e));
        true
    }
}
