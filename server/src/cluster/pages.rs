//! \[EXTENSION\] A page node (RULES.md D3106). It keeps the pages of each
//! range of CLUSTER.RANGES, as a database that follows the range's log.
//! The database is on a store (RULES.md D1530), the target CLUSTER.STORE
//! names or a directory in the node's own, at the range's path
//! (`range_path`), so its checkpoints are kept as objects naming the files
//! as they stood (RULES.md D1537). A compute node opens the range from the
//! newest of them, read object by object over the node's links
//! (`cluster/pages_target.rs`).
//!
//! Each range has a thread of its own. It makes the range's group if no
//! log node holds it, opens the database to follow the range's log
//! (`cluster/service_log.rs`), and then replays the records the group
//! commits as they come. The database checkpoints as its settings say,
//! each checkpoint kept for CLUSTER.KEEP_SECONDS, and the thread tells the
//! log nodes the floor, the start of the oldest checkpoint kept, below
//! which no record is needed. The files the database never syncs, its
//! spill and older versions, are in memory, as a crash loses them anyway.
//!
//! The node shows its log nodes and its ranges in INFORMATION_SCHEMA's
//! cluster views (`pages/shown.rs`, RULES.md D3551).
//!
//! A range is kept by one page node. Its store and the log together hold
//! it, so a page node lost with its disk is replaced by one over the same
//! store, which claims the range's space (RULES.md D1534).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::backup::{BackupTarget, DirectoryTarget};
use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{KeptCheckpoint, StoreFileSystem, StoreOptions, space_name};
use turborel::error::{Code, Result, SqlError};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};
use turborel_replication::service::{Answer, Pinned, Refusal, Request, Status};
use turborel_replication::{Lsn, ReplicaId};

use super::client::LogClient;
use super::service_log::{ServiceLog, ServiceLogs};
use super::shown as cluster_shown;
use super::stores::RangeStores;
use crate::replication::{Hub, Serve, TcpTransport, client_tls};

mod shown;

/// \[DESIGN\] The bytes of records a page node replays at once.
const REPLAY_BYTES: u32 = 4 << 20;

/// \[EXTENSION\] The path of range `range`'s database, the same in every
/// store and on every node, so its objects are named alike.
pub fn range_path(range: u64) -> PathBuf {
    PathBuf::from(format!("/turborel/range{range}"))
}

/// \[EXTENSION\] How a page node is made.
pub struct PagesConfig {
    /// The address it takes links at.
    pub listen: String,
    /// The ranges it keeps.
    pub ranges: Vec<u64>,
    /// The log nodes, by number.
    pub log_nodes: BTreeMap<ReplicaId, String>,
    /// The time between its ticks.
    pub tick: Duration,
    /// The seconds each checkpoint is kept.
    pub keep_seconds: u64,
    /// The bytes of its store's cache, for each range.
    pub cache_bytes: usize,
}

/// A range opened.
struct Open {
    db: Database,
    store: Arc<dyn BackupTarget>,
    /// The store's file system its database is on.
    fs: Arc<dyn FileSystem>,
    replayed: AtomicU64,
    floor: AtomicU64,
    /// The position the newest checkpoint its store keeps holds the log
    /// through, 0 before one is kept.
    checkpoint: AtomicU64,
}

/// A range as the node keeps it.
struct Range {
    number: u64,
    client: Arc<LogClient>,
    open: OnceLock<Open>,
    /// Why it is not open yet, as its last attempt failed.
    failed: Mutex<Option<String>>,
}

/// The ranges, and whether the node stops.
struct Ranges {
    kept: BTreeMap<u64, Arc<Range>>,
    store: Arc<dyn BackupTarget>,
    /// The stores of CLUSTER.RANGE_STORES, taken again at each tick, if
    /// the node is started from its settings (RULES.md D3763).
    placing: Option<Arc<RangeStores>>,
    stopping: AtomicBool,
    config: PagesConfig,
    /// Whether its ranges' databases run their jobs only when asked, as a
    /// simulator asks (RULES.md D3113).
    manual: bool,
}

/// \[EXTENSION\] A page node started.
pub struct PageNode {
    ranges: Arc<Ranges>,
    hub: Option<Arc<Hub>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// An error of the page node's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3106: {why}"))
}

/// \[EXTENSION\] The store of a page node kept in `dir`: the target at
/// `location` if one is named, opened by `db`, else a directory target in
/// `dir`'s `cluster/store`.
///
/// # Errors
///
/// As the target is opened or made.
pub fn store_of(db: &Database, dir: &Path, location: &str) -> Result<Arc<dyn BackupTarget>> {
    if location.is_empty() {
        let root = dir.join(super::logs::GROUPS_DIR).join("store");
        return Ok(Arc::new(DirectoryTarget::new(&root.display().to_string(), &root)?));
    }
    db.open_target(location)
}

impl PageNode {
    /// \[EXTENSION\] Starts the page node `config` says over `stores`, its
    /// hub listening on `runtime`, each range on a thread of its own,
    /// which takes CLUSTER.RANGE_STORES again at each tick (RULES.md D3763).
    ///
    /// # Errors
    ///
    /// As the hub fails to listen, or a thread cannot be made.
    pub fn start(db: &Database, runtime: &Handle, stores: Arc<RangeStores>, config: PagesConfig) -> Result<PageNode> {
        let tls = client_tls(db)?;
        let wait = config.tick.saturating_mul(100);
        let client = |&range: &u64| (range, Arc::new(LogClient::new(range, &config.log_nodes, tls.as_ref(), (wait, config.tick))));
        let clients = config.ranges.iter().map(client).collect();
        let (listen, tick) = (config.listen.clone(), config.tick);
        let store: Arc<dyn BackupTarget> = Arc::<RangeStores>::clone(&stores);
        let mut node = PageNode::begun(db, (store, Some(stores)), config, clients)?;
        let serve: Arc<dyn Serve> = Arc::<Ranges>::clone(&node.ranges);
        let hub = Arc::new(Hub::new(db, (listen, tick), serve)?);
        hub.serve(runtime, db)?;
        node.hub = Some(hub);
        Ok(node)
    }

    /// \[EXTENSION\] Starts as `start` does with no listener, each range
    /// followed through its client of `clients`, as a simulator gives them
    /// and asks it through `answer`.
    ///
    /// # Errors
    ///
    /// As a thread cannot be made, or the cluster's views registered.
    pub fn start_over(
        db: &Database,
        store: Arc<dyn BackupTarget>,
        config: PagesConfig,
        clients: BTreeMap<u64, Arc<LogClient>>,
    ) -> Result<PageNode> {
        PageNode::begun(db, (store, None), config, clients)
    }

    /// Starts as `start_over` says over `kept.0`, its stores `kept.1` taken
    /// again at each tick if given.
    fn begun(
        db: &Database,
        (store, placing): (Arc<dyn BackupTarget>, Option<Arc<RangeStores>>),
        config: PagesConfig,
        clients: BTreeMap<u64, Arc<LogClient>>,
    ) -> Result<PageNode> {
        let ranges = Ranges::of((store, placing), config, clients, false);
        cluster_shown::register(db, &ranges, false)?;
        let mut threads = Vec::new();
        for range in ranges.kept.values() {
            let (keeping, of) = (Arc::clone(&ranges), Arc::clone(range));
            let telling = db.clone();
            // Through the thread manager's builder, labeled and given its
            // stack (RULES.md D55, R-SAFE-5).
            let thread = turborel::threads::builder(format!("turborel-pages-{}", range.number))
                .spawn(move || keeping.keep(&of, &telling))
                .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3106: no thread for a range: {e}")))?;
            threads.push(thread);
        }
        Ok(PageNode { ranges, hub: None, threads: Mutex::new(threads) })
    }

    /// \[EXTENSION\] Starts as `start_over` does with no thread: each
    /// range is kept a step at each `step`, and its database runs its jobs
    /// at each `run_due`, as a simulator calls them, so a run is the same
    /// each time its seed is (RULES.md D3113).
    pub fn stepped(store: Arc<dyn BackupTarget>, config: PagesConfig, clients: BTreeMap<u64, Arc<LogClient>>) -> PageNode {
        PageNode { ranges: Ranges::of((store, None), config, clients, true), hub: None, threads: Mutex::default() }
    }

    /// \[EXTENSION\] Keeps each range a step, as its thread does at each
    /// turn, a failure told through `db`.
    pub fn step(&self, db: &Database) {
        for range in self.ranges.kept.values() {
            let _wait = self.ranges.keep_once(range, db);
        }
    }

    /// \[EXTENSION\] Runs the jobs due of each range's database opened.
    ///
    /// # Errors
    ///
    /// As a database's `run_due`.
    pub fn run_due(&self) -> Result<()> {
        self.ranges.kept.values().filter_map(|range| range.open.get()).try_for_each(|open| open.db.run_due())
    }

    /// \[EXTENSION\] Its answer to a compute node's `request`, as its
    /// listener gives it.
    pub fn answer(&self, request: &Request) -> Answer {
        self.ranges.answer(request)
    }

    /// \[EXTENSION\] Through where it replayed `range`, if it opened it.
    pub fn replayed(&self, range: u64) -> Option<Lsn> {
        let open = self.ranges.kept.get(&range)?.open.get()?;
        Some(Lsn(open.replayed.load(Ordering::Acquire)))
    }

    /// \[EXTENSION\] Why `range` is not open yet, if its last opening
    /// failed and it is not.
    pub fn failure(&self, range: u64) -> Option<String> {
        let kept = self.ranges.kept.get(&range)?;
        if kept.open.get().is_some() {
            return None;
        }
        kept.failed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] The database of `range`, if it opened it.
    pub fn database(&self, range: u64) -> Option<Database> {
        Some(self.ranges.kept.get(&range)?.open.get()?.db.clone())
    }

    /// \[EXTENSION\] Stops the node: its hub, then each range's thread,
    /// then each range's database, closed.
    pub fn stop(&self) {
        if let Some(hub) = &self.hub {
            hub.stop();
        }
        self.ranges.stopping.store(true, Ordering::Release);
        for thread in self.threads.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            // A thread that panicked has nothing more to stop.
            let _ended = thread.join();
        }
        for range in self.ranges.kept.values() {
            if let Some(open) = range.open.get() {
                // A database that fails to close is left as a crash leaves it.
                let _closed = open.db.close();
            }
        }
    }
}

impl Ranges {
    /// The ranges of `clients`, kept in `store` as `config` says, `placing`
    /// taken again at each tick if given.
    fn of(
        (store, placing): (Arc<dyn BackupTarget>, Option<Arc<RangeStores>>),
        config: PagesConfig,
        clients: BTreeMap<u64, Arc<LogClient>>,
        manual: bool,
    ) -> Arc<Ranges> {
        let made = |(number, client): (u64, Arc<LogClient>)| {
            (number, Arc::new(Range { number, client, open: OnceLock::new(), failed: Mutex::default() }))
        };
        let kept = clients.into_iter().map(made).collect();
        Arc::new(Ranges { kept, store, placing, stopping: AtomicBool::new(false), config, manual })
    }

    /// Whether the node stops.
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Keeps `range` until the node stops: made, opened, then followed. A
    /// failure is told through `db` and tried again a tick later.
    fn keep(&self, range: &Range, db: &Database) {
        while !self.stopping() {
            std::thread::sleep(self.keep_once(range, db));
        }
    }

    /// Keeps `range` a step: made and opened, or followed. How long to
    /// wait before the next: none after records replayed, a tick when none
    /// came, ten after a failure, told through `db`. CLUSTER.RANGE_STORES
    /// is taken again first, so a range opened is placed as it now says.
    fn keep_once(&self, range: &Range, db: &Database) -> Duration {
        if let Some(placing) = &self.placing {
            placing.retake(db);
        }
        let kept = match range.open.get() {
            Some(open) => follow(range, open),
            None => self.open(range).map(|open| {
                // A range is kept by one thread or step at a time, so it
                // is never set before.
                let _first = range.open.set(open);
                true
            }),
        };
        match kept {
            Ok(true) => Duration::ZERO,
            Ok(false) => self.config.tick,
            Err(e) => {
                if range.open.get().is_none() {
                    *range.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(e.to_string());
                }
                db.tell(&turborel::diagnostics::Event::Failed(e));
                self.config.tick.saturating_mul(10)
            }
        }
    }

    /// `range`'s database, made in the group if new, opened to follow.
    fn open(&self, range: &Range) -> Result<Open> {
        if !range.client.create()? {
            return Err(refused(&format!("the log nodes do not all answer, so range {} is not made yet", range.number)));
        }
        let db = Database::new();
        if self.manual {
            db.set_job_policy(JobPolicy::Manual)?;
        }
        let seconds = i128::from(self.config.keep_seconds);
        db.set_setting("STORAGE.RETAIN_SECONDS", &Value::Exact(Decimal::new(seconds, 0)))?;
        let log = Arc::new(ServiceLog::new(Arc::clone(&range.client)));
        db.set_log_storage(Box::new(ServiceLogs(log)))?;
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let options = StoreOptions { cache_bytes: self.config.cache_bytes, local, budget: None };
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(Arc::clone(&self.store), options)?);
        let holds = db.open_following(&fs, &range_path(range.number), &OpenOptions::default())?;
        let (replayed, floor, checkpoint) = (AtomicU64::new(holds.0), AtomicU64::new(0), AtomicU64::new(0));
        Ok(Open { db, store: Arc::clone(&self.store), fs, replayed, floor, checkpoint })
    }
}

/// Replays the records `range`'s group committed past those replayed,
/// and tells the floor if it rose. Whether there were any.
fn follow(range: &Range, open: &Open) -> Result<bool> {
    let from = Lsn(open.replayed.load(Ordering::Acquire).saturating_add(1));
    let (_, records) = range.client.read(from, REPLAY_BYTES)?;
    let any = !records.is_empty();
    if any {
        let last = Standby::replay(&open.db, &mut records.into_iter().map(Ok))?;
        open.replayed.fetch_max(last.0, Ordering::AcqRel);
    }
    let held = kept(open, range.number)?;
    if held.is_empty() {
        // A range new, or opened from no kept checkpoint, takes one so a
        // compute node may pin it. One refused now is taken later.
        let _later = open.db.checkpoint();
    }
    open.checkpoint.fetch_max(held.iter().map(|k| k.through).max().unwrap_or(0), Ordering::AcqRel);
    let floor = held.iter().map(|k| k.start).min().unwrap_or(0);
    if floor > open.floor.load(Ordering::Acquire) {
        range.client.floor(Lsn(floor))?;
        open.floor.store(floor, Ordering::Release);
    }
    Ok(any)
}

/// The checkpoints of range `range` its store keeps, as `open` holds it.
fn kept(open: &Open, range: u64) -> Result<Vec<KeptCheckpoint>> {
    let versions = open.fs.versions().ok_or_else(|| refused("the range's file system keeps no versions"))?;
    versions.checkpoints(&range_path(range))
}

/// The answer of `range`, kept and not open yet, to `request`: a status
/// of a group not known, and else a refusal telling why it is not open.
fn unopened(range: &Range, request: &Request) -> Answer {
    match request {
        Request::Status { .. } => Answer::Status(Status {
            known: false,
            serving: false,
            committed: Lsn(0),
            epoch: 0,
            leader: String::new(),
            nonce: 0,
            floor: Lsn(0),
        }),
        Request::Create { .. }
        | Request::Claim { .. }
        | Request::Append { .. }
        | Request::Sync { .. }
        | Request::Read { .. }
        | Request::Floor { .. }
        | Request::Pin { .. }
        | Request::Unpin { .. }
        | Request::Get { .. }
        | Request::List { .. }
        | Request::Size { .. } => {
            let failed = range.failed.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let why = failed.unwrap_or_else(|| "it is opening".to_owned());
            Answer::Refused(Refusal::Failed(format!("[EXTENSION] RULES.md D3106: range {} is not open yet: {why}", range.number)))
        }
    }
}

impl Serve for Ranges {
    fn answer(&self, request: &Request) -> Answer {
        let group = request.group();
        let Some(range) = self.kept.get(&group) else { return Answer::Refused(Refusal::NoGroup) };
        let Some(open) = range.open.get() else { return unopened(range, request) };
        answered(open, group, request).unwrap_or_else(|e| {
            // An object not there is told as such, as a target says it.
            let why = if e.code == Code::Api { format!("no such object: {}", e.msg) } else { e.to_string() };
            Answer::Refused(Refusal::Failed(why))
        })
    }

    fn transport(&self, _group: u64) -> Option<Arc<TcpTransport>> {
        None
    }
}

/// The answer of `open`, range `range`'s database, to `request`.
fn answered(open: &Open, range: u64, request: &Request) -> Result<Answer> {
    let store = &*open.store;
    match request {
        Request::Status { .. } => Ok(Answer::Status(Status {
            known: true,
            serving: true,
            committed: Lsn(open.replayed.load(Ordering::Acquire)),
            epoch: 0,
            leader: String::new(),
            nonce: 0,
            floor: Lsn(open.floor.load(Ordering::Acquire)),
        })),
        Request::Pin { .. } => newest(open, range),
        Request::Unpin { .. } => Ok(Answer::Done),
        Request::Get { name, offset, most, .. } => Ok(Answer::Bytes(store.read(within(range, name)?, *offset, *most)?)),
        Request::List { prefix, .. } => {
            let space = format!("{}/", space_name(&range_path(range)));
            let names = store.list(prefix)?.into_iter().filter(|name| name.starts_with(&space)).collect();
            Ok(Answer::Names(names))
        }
        Request::Size { name, .. } => Ok(Answer::Size(store.size(within(range, name)?)?)),
        Request::Create { .. }
        | Request::Claim { .. }
        | Request::Append { .. }
        | Request::Sync { .. }
        | Request::Read { .. }
        | Request::Floor { .. } => Err(refused("a page node keeps no log, so ask a log node")),
    }
}

/// `name`, if it is an object of range `range`'s space or a prefix of one.
fn within(range: u64, name: &str) -> Result<&str> {
    let space = space_name(&range_path(range));
    if name.strip_prefix(&space).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')) {
        return Ok(name);
    }
    Err(refused(&format!("{name} is no object of range {range}")))
}

/// The newest checkpoint of `range` kept, as a compute node pins it.
fn newest(open: &Open, range: u64) -> Result<Answer> {
    let newest = kept(open, range)?.into_iter().max_by_key(|k| (k.through, k.manifest));
    let k = newest.ok_or_else(|| refused(&format!("range {range} has no checkpoint kept yet")))?;
    Ok(Answer::Pinned(Pinned { manifest: k.manifest, start: Lsn(k.start), through: Lsn(k.through) }))
}
