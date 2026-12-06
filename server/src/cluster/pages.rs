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
//!
//! The ranges kept change while the node runs (`pages/live.rs`, RULES.md
//! D3602, D3603). A range taken on gets a thread and is made and opened as
//! one named at the start is, one let go has its thread ended and its
//! database closed, and one dropped is let go, its pages removed from the
//! store and its group from every log node. A range made new may be seeded
//! from a backup and the archive (`pages/seeded.rs`, RULES.md D3600).
//!
//! A range is copied as of a point at its compute node's asking, the copy
//! a range of its own that shares the parent's checkpoint in the store
//! (`pages/copied.rs`, RULES.md D3730, D3731). Each range's checkpoints are
//! kept for its own keep, CLUSTER.RANGE_KEEP_SECONDS's or else
//! CLUSTER.KEEP_SECONDS (RULES.md D3733), and the floor told the log nodes
//! is the start of the oldest checkpoint kept within it (RULES.md D3734).
//! A range is restored in place as of a point at its compute node's asking,
//! keeping its number, group and bounds (`pages/restored.rs`, RULES.md
//! D3750 to D3754).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::backup::{BackupTarget, DirectoryTarget};
use turborel::db::backup::RestoreReport;
use turborel::db::{Database, OpenOptions, Standby};
use turborel::diagnostics::{Event, Restored};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{KeptCheckpoint, StoreFileSystem, StoreOptions, space_name};
use turborel::error::{Code, Result, SqlError};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};
use turborel_replication::service::{Answer, Request};
use turborel_replication::{Lsn, ReplicaId};

use super::client::LogClient;
use super::service_log::{ServiceLog, ServiceLogs};
use super::shown as cluster_shown;
use super::stores::RangeStores;
use crate::replication::{Hub, Serve, client_tls};

mod copied;
mod live;
mod restored;
mod seeded;
mod serve;
mod shown;

#[cfg(test)]
pub(crate) use copied::cut as copy_cut;
pub use live::{Clients, RangeState};
#[cfg(test)]
pub(crate) use restored::cut as restore_cut;
#[cfg(test)]
pub(crate) use seeded::held as seed_held;
pub use seeded::{RangeSeed, seeding_path};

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
    /// The backup and archive a range it makes new is seeded from, if any
    /// (RULES.md D3600).
    pub seed: Option<RangeSeed>,
}

/// A range opened.
struct Open {
    db: Database,
    store: Arc<dyn BackupTarget>,
    /// The store's file system its database is on.
    fs: Arc<dyn FileSystem>,
    /// Its database's log, the log service's.
    log: Arc<ServiceLog>,
    /// The spaces of the store whose objects are its own: its own, and the
    /// spaces it is a copy of, whose objects its files share (RULES.md
    /// D3732).
    spaces: Vec<String>,
    /// The seconds its checkpoints are kept, as last given its database.
    keep: AtomicU64,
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
    /// The backup and archive it is seeded from if it is made new.
    seed: Option<RangeSeed>,
    /// Whether it is being seeded now.
    seeding: AtomicBool,
    /// \[EXTENSION\] Whether it is being restored in place now, so no
    /// checkpoint of it is pinned (`pages/restored.rs`, RULES.md D3752).
    restoring: AtomicBool,
    /// Whether it was let go, so its thread ends.
    gone: AtomicBool,
}

/// The ranges, and whether the node stops.
struct Ranges {
    kept: Mutex<BTreeMap<u64, Arc<Range>>>,
    store: Arc<dyn BackupTarget>,
    /// The stores of CLUSTER.RANGE_STORES, taken again at each tick, if
    /// the node is started from its settings (RULES.md D3763).
    placing: Option<Arc<RangeStores>>,
    stopping: AtomicBool,
    config: PagesConfig,
    /// Whether its ranges' databases run their jobs only when asked, as a
    /// simulator asks (RULES.md D3113).
    manual: bool,
    /// What makes the client of a range taken on while the node runs.
    clients: OnceLock<Clients>,
    /// The ranges dropped whole since the node started, asked no more.
    dropped: Mutex<BTreeSet<u64>>,
    /// Each range's thread, by its range, and the watch's, by none.
    threads: Mutex<Vec<(Option<u64>, JoinHandle<()>)>>,
    /// The node's own database, whose settings name its ranges and their
    /// keeps, once it runs with one.
    node: OnceLock<Database>,
    /// Held while a copy of a range is made, so two are made one at a time.
    copying: Mutex<()>,
    /// Itself, held weakly, so a copy takes on the range it made.
    me: Weak<Ranges>,
}

/// \[EXTENSION\] A page node started.
pub struct PageNode {
    ranges: Arc<Ranges>,
    hub: Option<Arc<Hub>>,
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
    /// which takes CLUSTER.RANGE_STORES again at each tick (RULES.md
    /// D3763), and a watch that takes on and lets go ranges as `db`'s
    /// settings come to say (`live.rs`).
    ///
    /// # Errors
    ///
    /// As the hub fails to listen, or a thread cannot be made.
    pub fn start(db: &Database, runtime: &Handle, stores: Arc<RangeStores>, config: PagesConfig) -> Result<PageNode> {
        let tls = client_tls(db)?;
        let wait = config.tick.saturating_mul(100);
        let (log_nodes, tick) = (config.log_nodes.clone(), config.tick);
        let made: Clients = Arc::new(move |range| Arc::new(LogClient::new(range, &log_nodes, tls.as_ref(), (wait, tick))));
        let clients = config.ranges.iter().map(|&range| (range, made(range))).collect();
        let listen = config.listen.clone();
        let store: Arc<dyn BackupTarget> = Arc::<RangeStores>::clone(&stores);
        let mut node = PageNode::begun(db, (store, Some(stores)), config, clients)?;
        node.set_clients(made);
        node.watch(db)?;
        let serve: Arc<dyn Serve> = Arc::<Ranges>::clone(&node.ranges);
        let hub = Arc::new(Hub::new(db, (listen, tick), serve)?);
        hub.serve(runtime, db)?;
        node.hub = Some(hub);
        Ok(node)
    }

    /// \[EXTENSION\] Starts as `start` does with no listener and no
    /// watch, each range followed through its client of `clients`, as a
    /// simulator gives them and asks it through `answer`.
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
        let node = PageNode { ranges: Ranges::of((store, placing), config, clients, false), hub: None };
        // Set once, as the node starts.
        let _first = node.ranges.node.set(db.clone());
        cluster_shown::register(db, &node.ranges, false)?;
        for range in node.ranges.all() {
            node.thread_for(db, &range)?;
        }
        Ok(node)
    }

    /// \[EXTENSION\] Starts as `start_over` does with no thread: each
    /// range is kept a step at each `step`, and its database runs its jobs
    /// at each `run_due`, as a simulator calls them, so a run is the same
    /// each time its seed is (RULES.md D3113).
    pub fn stepped(store: Arc<dyn BackupTarget>, config: PagesConfig, clients: BTreeMap<u64, Arc<LogClient>>) -> PageNode {
        PageNode { ranges: Ranges::of((store, None), config, clients, true), hub: None }
    }

    /// Starts the thread that keeps `range`, as its node's `db` tells, if
    /// the node runs threads.
    fn thread_for(&self, db: &Database, range: &Arc<Range>) -> Result<()> {
        if self.ranges.manual {
            return Ok(());
        }
        let (keeping, of, telling) = (Arc::clone(&self.ranges), Arc::clone(range), db.clone());
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let thread = turborel::threads::builder(format!("turborel-pages-{}", range.number))
            .spawn(move || keeping.keep(&of, &telling))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3106: no thread for a range: {e}")))?;
        self.ranges.threads.lock().unwrap_or_else(PoisonError::into_inner).push((Some(range.number), thread));
        Ok(())
    }

    /// \[EXTENSION\] Keeps each range a step, as its thread does at each
    /// turn, a failure told through `db`.
    pub fn step(&self, db: &Database) {
        for range in self.ranges.all() {
            let _wait = self.ranges.keep_once(&range, db);
        }
    }

    /// \[EXTENSION\] Runs the jobs due of each range's database opened.
    ///
    /// # Errors
    ///
    /// As a database's `run_due`.
    pub fn run_due(&self) -> Result<()> {
        self.ranges.all().iter().filter_map(|range| range.open.get()).try_for_each(|open| open.db.run_due())
    }

    /// \[EXTENSION\] Its answer to a compute node's `request`, as its
    /// listener gives it.
    pub fn answer(&self, request: &Request) -> Answer {
        self.ranges.answer(request)
    }

    /// \[EXTENSION\] Through where it replayed `range`, if it opened it.
    pub fn replayed(&self, range: u64) -> Option<Lsn> {
        let kept = self.ranges.range(range)?;
        let open = kept.open.get()?;
        Some(Lsn(open.replayed.load(Ordering::Acquire)))
    }

    /// \[EXTENSION\] Why `range` is not open yet, if its last opening
    /// failed and it is not.
    pub fn failure(&self, range: u64) -> Option<String> {
        let kept = self.ranges.range(range)?;
        if kept.open.get().is_some() {
            return None;
        }
        kept.failed.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] The database of `range`, if it opened it.
    pub fn database(&self, range: u64) -> Option<Database> {
        Some(self.ranges.range(range)?.open.get()?.db.clone())
    }

    /// \[EXTENSION\] Stops the node: its hub, then each range's thread and
    /// its watch, then each range's database, closed.
    pub fn stop(&self) {
        if let Some(hub) = &self.hub {
            hub.stop();
        }
        self.ranges.stopping.store(true, Ordering::Release);
        // Taken out before they are joined, as the watch may start a range's
        // thread meanwhile, which ends at once as the node stops, and is
        // taken at the next pass.
        loop {
            let threads = std::mem::take(&mut *self.ranges.threads.lock().unwrap_or_else(PoisonError::into_inner));
            if threads.is_empty() {
                break;
            }
            for (_, thread) in threads {
                // A thread that panicked has nothing more to stop.
                let _ended = thread.join();
            }
        }
        for range in self.ranges.all() {
            range.close();
        }
    }
}

impl Range {
    /// A range of `number`, followed through `client`, seeded as `seed`
    /// says if it is made new.
    fn new(number: u64, client: Arc<LogClient>, seed: Option<RangeSeed>) -> Range {
        Range {
            number,
            client,
            open: OnceLock::new(),
            failed: Mutex::default(),
            seed,
            seeding: AtomicBool::new(false),
            restoring: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        }
    }

    /// Closes its database, if it opened it.
    fn close(&self) {
        if let Some(open) = self.open.get() {
            // A database that fails to close is left as a crash leaves it.
            let _closed = open.db.close();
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
        let made = |(number, client): (u64, Arc<LogClient>)| (number, Arc::new(Range::new(number, client, config.seed.clone())));
        let kept = Mutex::new(clients.into_iter().map(made).collect());
        let (dropped, threads) = (Mutex::default(), Mutex::default());
        let (node, copying) = (OnceLock::new(), Mutex::default());
        Arc::new_cyclic(|me| Ranges {
            kept,
            store,
            placing,
            stopping: AtomicBool::new(false),
            config,
            manual,
            clients: OnceLock::new(),
            dropped,
            threads,
            node,
            copying,
            me: me.clone(),
        })
    }

    /// The ranges kept now.
    fn all(&self) -> Vec<Arc<Range>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    /// Range `range`, if it is kept.
    fn range(&self, range: u64) -> Option<Arc<Range>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner).get(&range).cloned()
    }

    /// Whether the node stops.
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Keeps `range` until the node stops or lets it go: made, opened, then
    /// followed. A failure is told through `db` and tried again later.
    fn keep(&self, range: &Range, db: &Database) {
        while !self.stopping() && !range.gone.load(Ordering::Acquire) {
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
            Some(open) => follow(range, open, self.keep_of(range.number)),
            None => self.open(range, db).map(|open| {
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
                db.tell(&Event::Failed(e));
                self.config.tick.saturating_mul(10)
            }
        }
    }

    /// The file system of the store, its local files in memory.
    fn store_fs(&self) -> Result<Arc<dyn FileSystem>> {
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let options = StoreOptions { cache_bytes: self.config.cache_bytes, local, budget: None };
        Ok(Arc::new(StoreFileSystem::new(Arc::clone(&self.store), options)?))
    }

    /// `range`'s database, made in the group if new, seeded if its seed
    /// says, which is told through the node's `db` as a restore is
    /// (RULES.md D3609), opened to follow.
    fn open(&self, range: &Range, node: &Database) -> Result<Open> {
        match &range.seed {
            Some(seed) => {
                if let Some(done) = self.seeded(range, seed)? {
                    node.tell(&Event::Restored(restored(range.number, &done)));
                }
            }
            None => {
                if !range.client.create()? {
                    return Err(refused(&format!("the log nodes do not all answer, so range {} is not made yet", range.number)));
                }
            }
        }
        let db = Database::new();
        if self.manual {
            db.set_job_policy(JobPolicy::Manual)?;
        }
        // The range's keep is its database's STORAGE.RETAIN_SECONDS by
        // default, kept nowhere, so a change of it holds at once (RULES.md
        // D3733).
        let keep = self.keep_of(range.number);
        db.set_setting_default(RETAIN_SECONDS, &seconds(keep))?;
        let log = Arc::new(ServiceLog::new(Arc::clone(&range.client)));
        db.set_log_storage(Box::new(ServiceLogs(Arc::clone(&log))))?;
        let fs = self.store_fs()?;
        // [EXTENSION] RULES.md D3752. A restore in place decided is finished
        // before the range opens, as after a crash.
        if let Some(done) = self.finish_restore(range, &fs)? {
            node.tell(&Event::Restored(done));
        }
        // A copy cut short, its space still marked, is refused here as by
        // any opener, and undone when a copy as the range is asked again
        // (RULES.md D3731).
        let path = range_path(range.number);
        let holds = db.open_following(&fs, &path, &OpenOptions::default())?;
        // What a restore finished kept, its pin and its records, goes.
        if let Err(e) = db.let_go_restore() {
            node.tell(&Event::Failed(e));
        }
        let spaces = spaces_of(&fs, &path)?;
        let (replayed, floor, checkpoint) = (AtomicU64::new(holds.0), AtomicU64::new(0), AtomicU64::new(0));
        Ok(Open { db, store: Arc::clone(&self.store), fs, log, spaces, keep: AtomicU64::new(keep), replayed, floor, checkpoint })
    }

    /// The seconds range `range`'s checkpoints are kept: its own of
    /// CLUSTER.RANGE_KEEP_SECONDS if the node's settings name one, and
    /// else CLUSTER.KEEP_SECONDS (RULES.md D3733). Settings that cannot be
    /// read leave the node's keep, and the watch tells why.
    fn keep_of(&self, range: u64) -> u64 {
        let own = self.node.get().and_then(|db| super::range_keeps(db).ok()).and_then(|keeps| keeps.get(&range).copied());
        own.unwrap_or(self.config.keep_seconds)
    }
}

/// What the restore that seeded range `range` did, `done`, as an event
/// tells it (RULES.md D3609).
fn restored(range: u64, done: &RestoreReport) -> Restored {
    Restored {
        range,
        backup: done.backup.clone(),
        chosen: done.chosen.why().to_owned(),
        records: done.records,
        last: done.last.0,
        timeline: done.timeline,
        branch: None,
    }
}

/// \[DESIGN\] The setting a range's keep is given its database as.
const RETAIN_SECONDS: &str = "STORAGE.RETAIN_SECONDS";
/// \[DESIGN\] The most copies deep a range's spaces are followed.
const COPIES_DEEP: usize = 64;
/// Microseconds in a second.
const MICROS: i64 = 1_000_000;

/// `n` seconds as a setting's value.
fn seconds(n: u64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// The spaces whose objects the range at `path` of `fs` reads: its own and,
/// if it is a copy, its parent's and theirs (RULES.md D3732).
fn spaces_of(fs: &Arc<dyn FileSystem>, path: &Path) -> Result<Vec<String>> {
    let versions = fs.versions().ok_or_else(|| refused("the range's file system keeps no versions"))?;
    let mut spaces = vec![space_name(path)];
    let mut at = path.to_path_buf();
    while spaces.len() < COPIES_DEEP {
        let Some(of) = versions.copy_of(&at)? else { break };
        spaces.push(space_name(&of.descriptor.parent));
        at = of.descriptor.parent;
    }
    Ok(spaces)
}

/// Replays the records `range`'s group committed past those replayed,
/// gives its database its keep of `keep` seconds if that changed, and
/// tells the floor if it rose. Whether there were any.
fn follow(range: &Range, open: &Open, keep: u64) -> Result<bool> {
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
    if open.keep.load(Ordering::Acquire) != keep {
        open.db.set_setting_default(RETAIN_SECONDS, &seconds(keep))?;
        open.keep.store(keep, Ordering::Release);
    }
    let floor = floor_of(&held, keep);
    if floor > open.floor.load(Ordering::Acquire) {
        range.client.floor(Lsn(floor))?;
        open.floor.store(floor, Ordering::Release);
    }
    Ok(any)
}

/// The floor of a range whose store keeps checkpoints `held` and whose
/// keep is `keep` seconds: the start of the oldest taken within the keep
/// of the newest, so a checkpoint kept past it only for a copy holds no
/// record on the log nodes, as the copy needs none (RULES.md D3734). Zero
/// if none is kept.
pub(crate) fn floor_of(held: &[KeptCheckpoint], keep: u64) -> u64 {
    let newest = held.iter().map(|k| k.taken).max().unwrap_or(0);
    let since = newest.saturating_sub(i64::try_from(keep).unwrap_or(i64::MAX).saturating_mul(MICROS));
    held.iter().filter(|k| k.taken >= since).map(|k| k.start).min().unwrap_or(0)
}

/// The checkpoints of range `range` its store keeps, as `open` holds it.
fn kept(open: &Open, range: u64) -> Result<Vec<KeptCheckpoint>> {
    let versions = open.fs.versions().ok_or_else(|| refused("the range's file system keeps no versions"))?;
    versions.checkpoints(&range_path(range))
}
