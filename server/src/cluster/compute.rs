//! \[EXTENSION\] A compute node's writer of a range (RULES.md D3107, D4120).
//! A node writes each of its ranges by one of these. It writes its range and
//! keeps no state of its own: every file it writes is in memory, over the
//! page nodes' objects, and its log is the log service's.
//!
//! It starts so. It pins the newest checkpoint a page node keeps, so it
//! waits while the range is being seeded (RULES.md D3604). It claims the
//! range's log, which fences the writer before it, so that writer appends
//! nothing more. It opens the range's database from the checkpoint to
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
//! range since, the node stops, as the range is that writer's. If every log
//! node answers that it holds the range no more, the range was dropped,
//! and the node stops too (RULES.md D3605). The watch asks that every
//! `DROP_TICKS` even while nothing fails, so an idle node stops as well.
//!
//! Each tick its watch asks the log nodes for the range's followers
//! (RULES.md D3741, D3742). The asking tells the log nodes that the writer
//! is alive, so a standby follower takes the range only once the writer
//! falls silent (`cluster/follower.rs`, RULES.md D3743). Given a runtime
//! (`spread`), the node spreads its queries' parts over the followers so
//! learned, as a replica spreads them over its group's members.
//!
//! The node shows its log and page nodes and its range in
//! INFORMATION_SCHEMA's cluster views (`compute/shown.rs`, RULES.md
//! D3551). A copy of its range named as a range is made by the page node
//! keeping it, a range of its own (`PagesTarget::copy_elsewhere`, RULES.md
//! D3730), and any other is refused, as what the node writes is in memory
//! (`PagesTarget::admits_copy`, RULES.md D3550). Its store keeps none of
//! the range's history, which the page node shows (RULES.md D3736).
//!
//! ALTER RANGE on the node has the page node restore the range in place,
//! and the node joins the range again from its restored checkpoint, as
//! does a node whose claim a page node's restore took (`compute/restore.rs`,
//! RULES.md D3750, D3753).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::{Lsn, ReplicaId};

use super::client::LogClient;
use super::clock::{Clock, passed, wall};
use super::follow;
use super::pages::range_path;
use super::pages_target::PagesTarget;
use super::service_log::{ServiceLog, ServiceLogs};
use super::shown as cluster_shown;
use crate::replication::{Ask, RangeParts};

pub mod linked;
mod restore;
mod shown;
mod tried;

#[cfg(test)]
pub(crate) use restore::held as join_held;
pub(super) use restore::restorer_of;
#[cfg(test)]
pub(crate) use tried::refused as promote_refused;

/// \[DESIGN\] The ticks between a watch's asking whether the range was
/// dropped while nothing failed, a view timeout (RULES.md D3923). So the
/// writer of a range dropped stops within the time a group takes to
/// replace a primary gone silent, and its asking, one request to each log
/// node, costs the log nodes a share of a view timeout's ticks, beside
/// the watch's one request each tick.
pub const DROP_TICKS: u64 = turborel_replication::vr::VIEW_TIMEOUT_TICKS;

/// \[EXTENSION\] How a compute node is made.
#[derive(Debug, Clone)]
pub struct ComputeConfig {
    /// The range it writes.
    pub range: u64,
    /// The log nodes, by number.
    pub log_nodes: BTreeMap<ReplicaId, String>,
    /// The page nodes' addresses.
    pub page_nodes: Vec<String>,
    /// The address its claim tells clients.
    pub address: String,
    /// \[EXTENSION\] The address it takes range links at, which its claim
    /// tells the other writers of its spanning database, CLUSTER.LISTEN,
    /// empty if it takes none (RULES.md D3788).
    pub link: String,
    /// The time between its ticks.
    pub tick: Duration,
    /// How long it waits for most log nodes to answer, a commit's sync
    /// among them, before it fails, a commit then in doubt.
    pub log_wait: Duration,
    /// How long it waits for the log and page nodes as it starts.
    pub patience: Duration,
    /// The bytes of its store's cache, its STORAGE.CACHE_BYTES (RULES.md
    /// D3920).
    pub cache_bytes: usize,
    /// The bytes of records it asks the log nodes for at once
    /// (CLUSTER.REQUEST_BYTES, RULES.md D3922).
    pub request_bytes: u32,
}

/// \[EXTENSION\] A compute node started.
pub struct ComputeNode {
    writer: Arc<Writer>,
    stopping: Arc<AtomicBool>,
    watch: Mutex<Option<JoinHandle<()>>>,
    /// \[EXTENSION\] Its range links, if it takes any (RULES.md D3788).
    links: Mutex<Option<linked::Links>>,
}

/// What a compute node writes as and to, or a standby follower once it
/// took its range (RULES.md D3743).
pub(super) struct Writer {
    db: Database,
    log: Arc<ServiceLog>,
    nonce: u64,
    address: String,
    /// Where it takes range links, empty if nowhere (RULES.md D3788).
    link: String,
    /// The clock it waits by, its patience and its tick.
    timing: (Arc<dyn Clock>, Duration, Duration),
    /// Whether its database writes, promoted. A try to serve again that
    /// fails leaves it false, so the next watch tries again.
    serving: AtomicBool,
    /// The latest claim of its own it knows, kept through a claim let go.
    claimed: AtomicU64,
    /// The watches since it last asked whether the range was dropped.
    watched: AtomicU64,
    /// The log nodes, by number, as CLUSTER.LOG_NODES names them.
    log_nodes: BTreeMap<ReplicaId, String>,
    /// Its store over the page nodes, once made, and the position the
    /// checkpoint it pinned holds the log through, each made again as it
    /// joins its range again once restored (RULES.md D3753).
    pages: (Mutex<Option<Arc<PagesTarget>>>, AtomicU64),
    /// The bytes of its store's cache.
    cache_bytes: usize,
    /// \[EXTENSION\] Whether ALTER RANGE restores its range now, so its
    /// watch leaves it be (RULES.md D3750).
    restoring: AtomicBool,
    /// Where it stands, as INFORMATION_SCHEMA.CLUSTER_RANGES shows it.
    phase: Mutex<Phase>,
    /// Its spreader over the range's followers, once given a runtime
    /// (RULES.md D3741).
    spread: OnceLock<Arc<RangeParts>>,
    /// Its tries to serve again that failed in a row (RULES.md D4282).
    tried: tried::Tried,
}

/// \[EXTENSION\] Where a compute node stands (RULES.md D3552).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    /// It claims its range and follows the log through its claim.
    Claiming,
    /// It writes.
    Serving,
    /// A try to serve again failed, and the next watch tries again.
    Waiting,
    /// Another writer claimed the range later, at this epoch, taking
    /// clients at this address, so the node stops.
    Fenced(u64, String),
    /// \[EXTENSION\] Its page node restores its range in place (RULES.md
    /// D3750).
    Restoring,
}

/// An error of the compute node's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3107: {why}"))
}

/// `attempt`'s outcome once it succeeds, tried every `tick` of `clock`
/// until `patience` is spent.
pub(super) fn patiently<T>(clock: &dyn Clock, (patience, tick): (Duration, Duration), mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
    let began = clock.now();
    loop {
        let e = match attempt() {
            Ok(done) => return Ok(done),
            Err(e) => e,
        };
        if passed(clock, began, patience) {
            return Err(e);
        }
        clock.sleep(tick);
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
        ComputeNode::start_over(db, config, super::links::links(db, config)?)
    }

    /// \[EXTENSION\] Starts as `start` does, over the log service's client
    /// `client` and the page nodes `pages`, as a simulator gives them.
    ///
    /// # Errors
    ///
    /// As `start`'s.
    pub fn start_over(db: &Database, config: &ComputeConfig, (client, pages): (Arc<LogClient>, Vec<Arc<dyn Ask>>)) -> Result<ComputeNode> {
        let writer = Arc::new(Writer::open(db, config, (client, pages), &wall())?);
        show_cluster(db, &writer)?;
        restorer_of(db, &writer)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let (watching, tick, watcher) = (Arc::clone(&stopping), config.tick, Arc::clone(&writer));
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let watch = turborel::threads::builder(format!("turborel-compute-{}", config.range))
            .spawn(move || watcher.watch(&watching, tick))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3107: no thread for the watch: {e}")))?;
        Ok(ComputeNode { writer, stopping, watch: Mutex::new(Some(watch)), links: Mutex::new(None) })
    }

    /// \[EXTENSION\] Starts as `start_over` does, waiting by `clock`, with
    /// no thread: its watch runs at each `step`, as a simulator calls it,
    /// so a run is the same each time its seed is (RULES.md D3113).
    ///
    /// # Errors
    ///
    /// As `start`'s.
    pub fn stepped(
        db: &Database,
        config: &ComputeConfig,
        nodes: (Arc<LogClient>, Vec<Arc<dyn Ask>>),
        clock: &Arc<dyn Clock>,
    ) -> Result<ComputeNode> {
        let writer = Arc::new(Writer::open(db, config, nodes, clock)?);
        show_cluster(db, &writer)?;
        restorer_of(db, &writer)?;
        Ok(ComputeNode { writer, stopping: Arc::new(AtomicBool::new(false)), watch: Mutex::new(None), links: Mutex::new(None) })
    }

    /// \[EXTENSION\] Watches its database once, as its watch's thread does
    /// at each tick. Whether the node goes on, not stopped.
    pub fn step(&self) -> bool {
        !self.stopping.load(Ordering::Acquire) && self.writer.watch_once()
    }

    /// \[EXTENSION\] The claim it writes under.
    pub fn epoch(&self) -> u64 {
        self.writer.log.epoch()
    }

    /// What it writes as, for the views of a node of several ranges.
    pub(super) fn writer(&self) -> &Arc<Writer> {
        &self.writer
    }

    /// \[EXTENSION\] Spreads its queries' parts over the range's
    /// followers, their links run on `runtime` (RULES.md D3741).
    ///
    /// # Errors
    ///
    /// As `RangeParts::new`, or the database is closed.
    pub fn spread(&self, runtime: &tokio::runtime::Handle) -> Result<()> {
        self.writer.spread(runtime)
    }

    /// \[EXTENSION\] Stops its watch, and its parts' links. The database
    /// is deposed by its close, as a replica's is.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(watch) = self.watch.lock().unwrap_or_else(PoisonError::into_inner).take() {
            // A watch that panicked has nothing more to stop.
            let _ended = watch.join();
        }
        self.writer.unspread();
        if let Some(links) = self.links.lock().unwrap_or_else(PoisonError::into_inner).take() {
            links.stop();
        }
    }

    /// \[EXTENSION\] Keeps `links`, its range links taken, until it stops
    /// (RULES.md D3788).
    pub fn linked(&self, links: Option<linked::Links>) {
        *self.links.lock().unwrap_or_else(PoisonError::into_inner) = links;
    }
}

impl Writer {
    /// Opens `db` as range `config.range`'s writer over `client` and
    /// `pages`, waiting by `clock`, as the module's documentation tells.
    fn open(
        db: &Database,
        config: &ComputeConfig,
        (client, pages): (Arc<LogClient>, Vec<Arc<dyn Ask>>),
        clock: &Arc<dyn Clock>,
    ) -> Result<Writer> {
        let log = Arc::new(ServiceLog::new(Arc::clone(&client)));
        let timing = (config.patience, config.tick);
        patiently(&**clock, timing, || {
            client.status().and_then(|s| if s.known { Ok(()) } else { Err(refused("the range is made by no log node yet")) })
        })?;
        let writer = Writer::made(db, config, log, clock);
        // Pinned before the claim, as a page node pins a range only once it
        // is open, so no writer claims a range being seeded (RULES.md D3604).
        let (manifest, through) = patiently(&**clock, timing, || PagesTarget::pin(config.range, &pages))?;
        // Asked again until a primary takes it, as the log nodes may be
        // choosing one; a claim taken twice is the node's own both times.
        patiently(&**clock, timing, || writer.log.claim(writer.nonce, (&writer.address, &writer.link)))?;
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let wait = (config.log_wait, config.tick);
        let target = Arc::new(PagesTarget::new(config.range, pages, manifest, wait).timed(Arc::clone(clock)));
        *writer.pages.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&target));
        writer.pages.1.store(through, Ordering::Release);
        // Reserved of the node's budget, and moved as its database's
        // STORAGE.CACHE_BYTES changes, as any store's cache (RULES.md D3920).
        let options = StoreOptions { cache_bytes: config.cache_bytes, local, budget: Some(db.memory_budget()?) };
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(target, options)?);
        db.set_log_storage(Box::new(ServiceLogs(Arc::clone(&writer.log))))?;
        let holds = db.open_following(&fs, &range_path(config.range), &OpenOptions::default())?;
        writer.serve_from(holds)?;
        writer.serving.store(true, Ordering::Release);
        writer.entered(Phase::Serving);
        Ok(writer)
    }

    /// The writer of `db` over `log`, as `config` makes it, waiting by
    /// `clock`, claiming nothing yet.
    fn made(db: &Database, config: &ComputeConfig, log: Arc<ServiceLog>, clock: &Arc<dyn Clock>) -> Writer {
        Writer {
            db: db.clone(),
            log,
            nonce: turborel_replication::nonce(),
            address: config.address.clone(),
            link: config.link.clone(),
            timing: (Arc::clone(clock), config.patience, config.tick),
            serving: AtomicBool::new(false),
            claimed: AtomicU64::new(0),
            watched: AtomicU64::new(0),
            log_nodes: config.log_nodes.clone(),
            pages: (Mutex::new(None), AtomicU64::new(0)),
            cache_bytes: config.cache_bytes,
            restoring: AtomicBool::new(false),
            phase: Mutex::new(Phase::Claiming),
            spread: OnceLock::new(),
            tried: tried::Tried::default(),
        }
    }

    /// \[EXTENSION\] Takes range `config.range` for `db`, a follower's
    /// database open over `log` and `target`, its checkpoint holding the
    /// log through `through`, and replayed through `replayed` (RULES.md
    /// D3743), taking range links at `link` if it is not empty. It claims
    /// the range, which fences the writer before it,
    /// replays from where it stands through its claim and is promoted, as a
    /// compute node is, with nothing opened again. A replay or promotion
    /// that fails leaves it to serve again at its next watch, as a failed
    /// log leaves a compute node.
    ///
    /// # Errors
    ///
    /// As the claim fails, the range then left as it was, or the cluster's
    /// views cannot be registered.
    pub(super) fn take_over(
        db: &Database,
        config: &ComputeConfig,
        (log, target, through): (Arc<ServiceLog>, Arc<PagesTarget>, u64),
        (clock, replayed, link): (&Arc<dyn Clock>, Lsn, &str),
    ) -> Result<Arc<Writer>> {
        let writer = Arc::new(Writer::made(db, config, log, clock));
        *writer.pages.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(target);
        writer.pages.1.store(through, Ordering::Release);
        // Its claim tells where it takes range links (RULES.md D3788), and
        // the restorer is set once the claim stands (RULES.md D4100).
        patiently(&**clock, (config.patience, config.tick), || writer.log.claim(writer.nonce, (&writer.address, link)))?;
        restorer_of(db, &writer)?;
        show_cluster(db, &writer)?;
        if let Err(e) = writer.serve_from(replayed) {
            writer.failed(e);
            return Ok(writer);
        }
        writer.serving.store(true, Ordering::Release);
        writer.entered(Phase::Serving);
        Ok(writer)
    }

    /// \[EXTENSION\] Spreads its database's queries' parts over the
    /// range's followers, their links run on `runtime` (RULES.md D3741).
    /// A second call keeps the first spreader.
    ///
    /// # Errors
    ///
    /// As `RangeParts::new`, or the database is closed.
    pub(super) fn spread(&self, runtime: &tokio::runtime::Handle) -> Result<()> {
        let (_, _, tick) = &self.timing;
        let parts = Arc::new(RangeParts::new(&self.db, self.log.client().group(), runtime, *tick)?);
        if self.spread.set(Arc::clone(&parts)).is_ok() {
            self.db.set_spreader(Some(parts))?;
        }
        Ok(())
    }

    /// \[EXTENSION\] The claim it writes under.
    pub(super) fn epoch(&self) -> u64 {
        self.log.epoch()
    }

    /// Spreads no more, its parts' links ended.
    pub(super) fn unspread(&self) {
        if let Some(parts) = self.spread.get() {
            // A database closed already spreads nothing.
            let _closed = self.db.set_spreader(None);
            parts.stop();
        }
    }

    /// Asks the log nodes for the range's followers, which tells them
    /// the writer is alive, and offers them to its spreader (RULES.md
    /// D3741, D3742). An ask that fails is asked again at the next tick.
    fn heard(&self) {
        if let Ok(addresses) = self.log.client().followers(self.nonce)
            && let Some(parts) = self.spread.get()
        {
            parts.offer(&addresses);
        }
    }

    /// Follows the log from past `holds` through the node's claim, every
    /// record before it, and promotes the database to write (RULES.md
    /// D3114).
    fn serve_from(&self, holds: Lsn) -> Result<()> {
        let (clock, patience, tick) = &self.timing;
        let positions = (Lsn(self.log.epoch()), Lsn(holds.0.saturating_add(1)));
        let read = |next: Lsn| self.log.client().read_next(next);
        let replay = |records: Vec<(Lsn, Vec<u8>)>| Standby::replay(&self.db, &mut records.into_iter().map(Ok)).map(|_| ());
        follow::caught_up(positions, (&**clock, *patience, *tick), read, replay)?;
        #[cfg(test)]
        tried::refused::point(&self.address, (positions.1.0, clock.now()))?;
        let log: Arc<dyn turborel::log::Log> = Arc::<ServiceLog>::clone(&self.log);
        Standby::promote(&self.db, log)
    }

    /// Watches the database every `tick` until `stopping`, serving again
    /// after its log failed, as the module's documentation tells.
    pub(super) fn watch(&self, stopping: &AtomicBool, tick: Duration) {
        while !stopping.load(Ordering::Acquire) {
            std::thread::sleep(tick);
            if !self.watch_once() {
                return;
            }
        }
    }

    /// Serves again if the database's log failed, or an earlier try to
    /// serve again did (RULES.md D3116), and is heard by the log nodes
    /// while it serves. Whether the node goes on: it stops once another
    /// writer holds the range.
    pub(super) fn watch_once(&self) -> bool {
        // [EXTENSION] RULES.md D3750. ALTER RANGE joins the range again
        // itself once its page node answered.
        if self.restoring.load(Ordering::Acquire) {
            return true;
        }
        let failure = self.db.log_failure();
        if failure.is_none() && self.serving.load(Ordering::Acquire) {
            self.heard();
            return self.standing();
        }
        // [EXTENSION] RULES.md D4282. A try that failed puts the next off.
        if !self.tried.due(self.timing.0.now()) {
            return true;
        }
        let why = failure.map_or_else(|| "an earlier try to serve again failed".to_owned(), |e| e.msg);
        self.serving.store(false, Ordering::Release);
        self.entered(Phase::Claiming);
        let Err(e) = self.serve_again() else {
            self.serving.store(true, Ordering::Release);
            self.entered(Phase::Serving);
            self.tried.served();
            return true;
        };
        if e.code == Code::Api {
            // Another writer holds the range now, or the database is
            // gone: the node stops.
            let _stopped = self.db.stop_node(&format!("{why}; then {}", e.msg));
            return false;
        }
        self.failed(e);
        true
    }

    /// Whether the range stands, asked of every log node once every
    /// `DROP_TICKS` watches. A range every log node answers it holds no
    /// more was dropped, and the node stops (RULES.md D3605).
    fn standing(&self) -> bool {
        if self.watched.fetch_add(1, Ordering::AcqRel).saturating_add(1) < DROP_TICKS {
            return true;
        }
        self.watched.store(0, Ordering::Release);
        // [EXTENSION] RULES.md D3753. A node that wrote nothing since its
        // range was restored elsewhere joins it again too.
        if let Ok(status) = self.log.client().status()
            && status.nonce != self.nonce
            && status.epoch > self.log.epoch()
            && status.leader.is_empty()
        {
            if let Err(e) = self.rejoin() {
                self.failed(e);
            }
            return true;
        }
        if !self.log.client().held_by_none() {
            return true;
        }
        let _stopped = self.db.stop_node(&dropped(self.log.client().group()).msg);
        false
    }

    /// Serves again after the log failed, if the claim in force is still
    /// the node's.
    fn serve_again(&self) -> Result<()> {
        let status = self.log.client().status()?;
        if !status.known && self.log.client().held_by_none() {
            return Err(dropped(self.log.client().group()));
        }
        let claimed = self.claimed.fetch_max(self.log.epoch(), Ordering::AcqRel).max(self.log.epoch());
        // [EXTENSION] RULES.md D3753. A later claim with no address is a
        // page node's that restores the range, or restored it, so the node
        // joins the range again from its checkpoint.
        if status.nonce != self.nonce && status.epoch > claimed && status.leader.is_empty() {
            return self.rejoin();
        }
        // A claim of its own whose answer was lost is its own still, and a
        // log node behind the group may tell of none or an earlier one, so
        // only a later claim of another's is that writer's (RULES.md D3116).
        if status.nonce != self.nonce && status.epoch > claimed {
            self.entered(Phase::Fenced(status.epoch, status.leader.clone()));
            return Err(refused(&format!(
                "range {} was claimed by {} since, so it is that writer's",
                self.log.client().group(),
                status.leader
            )));
        }
        if status.nonce != self.nonce {
            return Err(behind(status.epoch, claimed));
        }
        // [EXTENSION] RULES.md D4284. After a try that failed, the next
        // replays from the newest checkpoint, not the one it was opened from.
        if self.tried.failing() {
            return self.rejoin();
        }
        Standby::depose(&self.db)?;
        self.log.forget();
        self.log.claim(self.nonce, (&self.address, &self.link))?;
        let holds = Standby::reopen(&self.db)?;
        self.serve_from(holds)
    }
}

/// \[EXTENSION\] The error of a range every log node answers it holds no
/// more, as it was dropped (RULES.md D3605).
pub fn dropped(range: u64) -> SqlError {
    refused(&format!("range {range} was dropped, as no log node holds its log any more, so the node stops"))
}

/// Registers the cluster's views of `writer` with `db`, its database.
pub(super) fn show_cluster(db: &Database, writer: &Arc<Writer>) -> Result<()> {
    cluster_shown::register(db, writer, false)
}

impl Writer {
    /// It stands at `phase` now.
    fn entered(&self, phase: Phase) {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner) = phase;
    }

    /// Where it stands.
    fn phase(&self) -> Phase {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] Whether it writes its range now, as a connection
    /// naming the range is served by the node that does (RULES.md D3610,
    /// D4100). It does from its claim on, while it claims again or waits to,
    /// as its claim is the one in force. It does not while its range is
    /// restored, as its claim then names no address, nor once another
    /// writer fenced it.
    pub(super) fn writes(&self) -> bool {
        match self.phase() {
            Phase::Claiming | Phase::Serving | Phase::Waiting => true,
            Phase::Fenced(..) | Phase::Restoring => false,
        }
    }
}

/// The error of a status told by a log node behind the group, which knows
/// no claim as late as the node's own, so the node tries again.
fn behind(told: u64, claimed: u64) -> SqlError {
    let why = format!(
        "[EXTENSION] RULES.md D3116: a log node told of the claim at {told} only, behind the node's own at {claimed}, so it is asked again"
    );
    SqlError::new(Code::Connection, why).with_state(SqlState::CONNECTION_FAILURE)
}
