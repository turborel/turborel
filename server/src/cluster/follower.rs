//! \[EXTENSION\] A follower of a range (RULES.md D3606, D4120). A node
//! serves each of its ranges by one of these. It serves its range's reads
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
//! A read that finds no record past those replayed has its database
//! replayed through where the group committed, as the positions between
//! hold the service's own records, a claim or a floor (RULES.md D4285).
//! A read of the log that fails is tried again at the next tick, as a log
//! node lost and replaced leaves it for a while. If every log node answers
//! that it holds the range no more, the range was dropped, and the
//! follower stops (RULES.md D3605).
//!
//! Each tick it also tells the log nodes it follows, naming where it
//! takes a part's links if CLUSTER.LISTEN names an address (RULES.md
//! D3740). Its hub there takes the parts the writer's queries spread over
//! it, each read at the part's own snapshot once it replayed through the
//! part's position (RULES.md D1512, D3741). A follower whose CLUSTER.STANDBY
//! is ON stands by. Once the log nodes tell it the writer has not been
//! heard for `standby_ticks`, it takes the range (RULES.md D3743). It
//! claims it, which fences the writer, replays from where it stands
//! through its claim and is promoted, as a compute node is, with nothing
//! opened again, and then writes and is watched as a compute node is
//! (`cluster/compute.rs`).
//!
//! A range restored in place has the mark of its restore in its log
//! (RULES.md D3751). A follower's replay stops before it, and the follower
//! pins the restored range's checkpoint, once its page node answers one,
//! and opens its database again in place over a store of it
//! (`Database::reopen_over`), which ends the sessions it served (SQLSTATE
//! 08006), and follows on from there (RULES.md D3753). A standby never
//! takes a range whose claim in force has no address, a page node's that
//! restores it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::backup::ArchiveTarget;
use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::{StoreFileSystem, StoreOptions};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Refusal, Request};

use super::client::{LogClient, Read};
use super::clock::{Clock, wall};
use super::compute::linked::Links;
use super::compute::{ComputeConfig, Writer, dropped, patiently};
use super::follow;
use super::pages::range_path;
use super::pages_target::PagesTarget;
use super::service_log::{ServiceLog, ServiceLogs};
use crate::replication::{Ask, Hub, Serve, TcpTransport};

/// \[DESIGN\] The ticks a standby waits after the writer was last heard
/// before it takes the range. The writer is heard each tick. The log
/// group gives up a silent primary after its view timeout, and the
/// writer's asks wait out such a change, so a standby waits that long
/// for the writer's silence to mean anything and that long again for a
/// change of the log's primary the writer waits on: twice the view
/// timeout.
pub fn standby_ticks() -> u64 {
    turborel_replication::VrOptions::default().view_timeout_ticks.saturating_mul(2)
}

/// \[EXTENSION\] What a follower does beside following.
#[derive(Debug, Clone, Default)]
pub struct FollowConfig {
    /// Where it takes a part's links of its writer's queries, if anywhere
    /// (CLUSTER.LISTEN).
    pub listen: Option<String>,
    /// Whether it takes the range once the writer falls silent
    /// (CLUSTER.STANDBY).
    pub standby: bool,
}

/// \[EXTENSION\] A follower started.
pub struct FollowerNode {
    follower: Arc<Follower>,
    stopping: Arc<AtomicBool>,
    watch: Mutex<Option<JoinHandle<()>>>,
    hub: Option<Arc<Hub>>,
}

/// What a follower follows.
struct Follower {
    db: Database,
    client: Arc<LogClient>,
    /// Its log, which a standby claims, its store over the page nodes, and
    /// the position the checkpoint it pinned holds the log through, the
    /// latter two made again as it opens a restored range (RULES.md D3753).
    kept: (Arc<ServiceLog>, Mutex<(Arc<PagesTarget>, u64)>),
    /// Through where it replayed the log.
    replayed: AtomicU64,
    config: ComputeConfig,
    follow: FollowConfig,
    /// Its own number as it tells the log nodes it follows.
    holder: u64,
    /// The runtime its parts' links run on, if it was given one.
    runtime: Option<Handle>,
    /// The writer it became, once it took the range.
    taken: OnceLock<Arc<Writer>>,
    /// Its hub, if it takes parts, which takes its range links too once it
    /// takes the range.
    hub: OnceLock<Arc<Hub>>,
    /// Its range links, once it took the range (RULES.md D3788).
    links: Mutex<Option<Links>>,
}

/// An error of the follower's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3606: {why}"))
}

impl FollowerNode {
    /// \[EXTENSION\] Opens `db`, not yet opened, as a follower of range
    /// `config.range`, as the module's documentation tells, and watches
    /// it. The config's address is the one its claim tells if it takes the
    /// range. A hub at `follow.listen`, if one is named, runs on `runtime`.
    ///
    /// # Errors
    ///
    /// As the log nodes or page nodes fail to answer within its patience,
    /// the database fails to open or follow, or the hub fails to listen.
    pub fn start(db: &Database, config: &ComputeConfig, (follow, runtime): (&FollowConfig, Option<&Handle>)) -> Result<FollowerNode> {
        FollowerNode::start_over(db, config, (follow, runtime), super::links::links(db, config)?)
    }

    /// \[EXTENSION\] Starts as `start` does, over the log service's client
    /// `client` and the page nodes `pages`.
    ///
    /// # Errors
    ///
    /// As `start`'s.
    pub fn start_over(
        db: &Database,
        config: &ComputeConfig,
        (follow, runtime): (&FollowConfig, Option<&Handle>),
        nodes: (Arc<LogClient>, Vec<Arc<dyn Ask>>),
    ) -> Result<FollowerNode> {
        if follow.listen.is_some() && runtime.is_none() {
            return Err(refused("a follower taking parts needs a runtime for its hub"));
        }
        let mut node = FollowerNode::hubless(db, config, (follow, runtime), nodes)?;
        if let (Some(listen), Some(runtime)) = (&follow.listen, runtime) {
            match parts_hub(db, (listen, config.tick), &node.follower, runtime) {
                Ok(hub) => {
                    // Set once, as the node is made.
                    let _first = node.follower.hub.set(Arc::clone(&hub));
                    node.hub = Some(hub);
                }
                Err(e) => {
                    node.stop();
                    return Err(e);
                }
            }
        }
        Ok(node)
    }

    /// \[EXTENSION\] Starts as `start_over` does, with no hub of its own:
    /// a follower of several ranges takes their parts' links at one hub of
    /// its node's, which serves each range's by its group (RULES.md D4127).
    /// It still tells the log nodes the address `follow.listen` names.
    ///
    /// # Errors
    ///
    /// As `start`'s.
    pub fn hubless(
        db: &Database,
        config: &ComputeConfig,
        (follow, runtime): (&FollowConfig, Option<&Handle>),
        nodes: (Arc<LogClient>, Vec<Arc<dyn Ask>>),
    ) -> Result<FollowerNode> {
        let follower = Arc::new(Follower::open(db, (config, follow, runtime), nodes, &wall())?);
        let stopping = Arc::new(AtomicBool::new(false));
        let (watching, tick, watcher) = (Arc::clone(&stopping), config.tick, Arc::clone(&follower));
        // Through the thread manager's builder, labeled and given its stack
        // (RULES.md D55, R-SAFE-5).
        let watch = turborel::threads::builder(format!("turborel-follower-{}", config.range))
            .spawn(move || watcher.watch(&watching, tick))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3606: no thread for the watch: {e}")))?;
        Ok(FollowerNode { follower, stopping, watch: Mutex::new(Some(watch)), hub: None })
    }

    /// \[EXTENSION\] Takes its range links at `hub`, its node's that takes
    /// its parts, once it takes the range (RULES.md D3788, D4127).
    pub(super) fn takes_links_at(&self, hub: &Arc<Hub>) {
        // Set once, as the node of several ranges opens it.
        let _first = self.follower.hub.set(Arc::clone(hub));
    }

    /// What it writes as once it took its range, for the views of a node
    /// of several ranges.
    pub(super) fn taken(&self) -> Option<&Arc<Writer>> {
        self.follower.taken.get()
    }

    /// \[EXTENSION\] Through where it replayed the range's log.
    pub fn replayed(&self) -> Lsn {
        Lsn(self.follower.replayed.load(Ordering::Acquire))
    }

    /// \[EXTENSION\] The claim it writes under, once it took the range, a
    /// standby whose writer fell silent (RULES.md D3743).
    pub fn epoch(&self) -> Option<u64> {
        self.follower.taken.get().map(|writer| writer.epoch())
    }

    /// \[EXTENSION\] What tells whether it writes the range, for work
    /// that waits until it does (RULES.md D4070). It answers true once it
    /// took the range, false once it never will, as it is no standby or
    /// was stopped, and none while it stands by.
    pub fn writing(&self) -> impl Fn() -> Option<bool> + Send + Sync + 'static {
        let (follower, stopping) = (Arc::clone(&self.follower), Arc::clone(&self.stopping));
        move || {
            if follower.taken.get().is_some() {
                Some(true)
            } else if !follower.follow.standby || stopping.load(Ordering::Acquire) {
                Some(false)
            } else {
                None
            }
        }
    }

    /// \[EXTENSION\] The time between its watch's looks at the log, its
    /// CLUSTER tick.
    pub fn tick(&self) -> Duration {
        self.follower.config.tick
    }

    /// \[EXTENSION\] Stops its hub and its watch, and its parts' links if
    /// it took the range. The database is closed by its node.
    pub fn stop(&self) {
        if let Some(hub) = &self.hub {
            hub.stop();
        }
        self.stopping.store(true, Ordering::Release);
        if let Some(watch) = self.watch.lock().unwrap_or_else(PoisonError::into_inner).take() {
            // A watch that panicked has nothing more to stop.
            let _ended = watch.join();
        }
        if let Some(writer) = self.follower.taken.get() {
            writer.unspread();
        }
        if let Some(links) = self.follower.links.lock().unwrap_or_else(PoisonError::into_inner).take() {
            links.stop();
        }
    }
}

/// \[EXTENSION\] What a follower's hub serves: a part of its range's
/// queries, and no request (RULES.md D3741).
struct Parted(Arc<Follower>);

impl Serve for Parted {
    fn answer(&self, request: &Request) -> Answer {
        Answer::Refused(Refusal::Failed(format!("a follower answers no request of range {}", request.group())))
    }

    fn transport(&self, _group: u64) -> Option<Arc<TcpTransport>> {
        None
    }

    fn parted(&self, group: u64) -> Option<Database> {
        (group == self.0.config.range).then(|| self.0.db.clone())
    }
}

/// The hub of `follower`, of `db`, taking a part's links at `listen`, kept
/// alive as a node ticking every `tick` keeps them, on `runtime`.
fn parts_hub(db: &Database, (listen, tick): (&str, Duration), follower: &Arc<Follower>, runtime: &Handle) -> Result<Arc<Hub>> {
    let serve: Arc<dyn Serve> = Arc::new(Parted(Arc::clone(follower)));
    let hub = Arc::new(Hub::new(db, (listen.to_owned(), tick), serve)?.with_parts());
    hub.serve(runtime, db)?;
    Ok(hub)
}

impl Follower {
    /// Opens `db` as range `config.range`'s follower over `client` and
    /// `pages`, doing as `follow` says, waiting by `clock`, and replays the
    /// log through where the group tells it committed.
    fn open(
        db: &Database,
        (config, follow, runtime): (&ComputeConfig, &FollowConfig, Option<&Handle>),
        (client, pages): (Arc<LogClient>, Vec<Arc<dyn Ask>>),
        clock: &Arc<dyn Clock>,
    ) -> Result<Follower> {
        let timing = (config.patience, config.tick);
        patiently(&**clock, timing, || {
            client.status().and_then(|s| if s.known { Ok(()) } else { Err(refused("the range is made by no log node yet")) })
        })?;
        let (manifest, through) = patiently(&**clock, timing, || PagesTarget::pin(config.range, &pages))?;
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let wait = (config.log_wait, config.tick);
        let target = Arc::new(PagesTarget::new(config.range, pages, manifest, wait).timed(Arc::clone(clock)));
        // Reserved of the node's budget, as a compute node's (RULES.md D3920).
        let options = StoreOptions { cache_bytes: config.cache_bytes, local, budget: Some(db.memory_budget()?) };
        let store: Arc<dyn ArchiveTarget> = Arc::<PagesTarget>::clone(&target);
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(store, options)?);
        let log = Arc::new(ServiceLog::new(Arc::clone(&client)));
        db.set_log_storage(Box::new(ServiceLogs(Arc::clone(&log))))?;
        let holds = db.open_following(&fs, &range_path(config.range), &OpenOptions::default())?;
        let committed = client.status()?.committed;
        let follower = Follower {
            db: db.clone(),
            client,
            kept: (log, Mutex::new((target, through))),
            replayed: AtomicU64::new(holds.0),
            config: config.clone(),
            follow: follow.clone(),
            holder: turborel_replication::nonce(),
            runtime: runtime.cloned(),
            taken: OnceLock::new(),
            hub: OnceLock::new(),
            links: Mutex::new(None),
        };
        let read = |next: Lsn| follower.client.read_next(next);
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
        if self.db.restore_mark()?.is_some() {
            self.reopened()?;
        }
        Ok(())
    }

    /// Replays `records`, the next of the log as a read through `committed`
    /// gave them. A read that gave none found no record of the database's
    /// through `committed`, the positions past those replayed holding the
    /// service's own, a claim or a floor. So the database has replayed
    /// through it, and a part asked at a snapshot there is read (RULES.md
    /// D4285).
    fn replay_through(&self, (committed, records): Read) -> Result<()> {
        if !records.is_empty() {
            return self.replay(records);
        }
        self.db.replayed_through(committed)?;
        self.replayed.fetch_max(committed.0, Ordering::AcqRel);
        Ok(())
    }

    /// Opens its database again over the restored range's newest
    /// checkpoint, its replay stopped before the restore's mark, as the
    /// module says. A pin no page node answers yet, as none does while the
    /// range is restored, is asked again at the next tick.
    fn reopened(&self) -> Result<()> {
        let current = Arc::clone(&self.kept.1.lock().unwrap_or_else(PoisonError::into_inner).0);
        let (manifest, through) = PagesTarget::pin(self.config.range, current.pages())?;
        let target = Arc::new(current.again(manifest));
        let local: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
        let options = StoreOptions { cache_bytes: self.config.cache_bytes, local, budget: None };
        let store: Arc<dyn ArchiveTarget> = Arc::<PagesTarget>::clone(&target);
        let fs: Arc<dyn FileSystem> = Arc::new(StoreFileSystem::new(store, options)?);
        let holds = self.db.reopen_over(&fs)?;
        *self.kept.1.lock().unwrap_or_else(PoisonError::into_inner) = (target, through);
        self.replayed.store(holds.0, Ordering::Release);
        Ok(())
    }

    /// Replays what the group commits every `tick` until `stopping`, as
    /// the module's documentation tells, and once it took the range is
    /// watched as its writer.
    fn watch(&self, stopping: &AtomicBool, tick: Duration) {
        while !stopping.load(Ordering::Acquire) {
            std::thread::sleep(tick);
            let going = match self.taken.get() {
                Some(writer) => writer.watch_once(),
                None => self.watch_once(),
            };
            if !going {
                return;
            }
        }
    }

    /// Replays the records committed past those replayed, and tells the
    /// log nodes it follows. Whether the follower goes on: it stops once
    /// the range was dropped.
    fn watch_once(&self) -> bool {
        let from = Lsn(self.replayed.load(Ordering::Acquire).saturating_add(1));
        if let Err(e) = self.client.read_next(from).and_then(|read| self.replay_through(read)) {
            if self.client.held_by_none() {
                let _stopped = self.db.stop_node(&dropped(self.client.group()).msg);
                return false;
            }
            self.db.tell(&turborel::diagnostics::Event::Failed(e));
            return true;
        }
        self.followed();
        true
    }

    /// Tells the log nodes it follows, if it takes parts or stands by,
    /// and takes the range if it stands by and the writer fell silent
    /// (RULES.md D3740, D3743). An ask that fails is asked again at the
    /// next tick.
    fn followed(&self) {
        if self.follow.listen.is_none() && !self.follow.standby {
            return;
        }
        let address = self.follow.listen.clone().unwrap_or_default();
        let Ok(silent) = self.client.follow(self.holder, &address) else { return };
        let ticks = u32::try_from(standby_ticks()).unwrap_or(u32::MAX);
        if self.follow.standby && silent >= self.config.tick.saturating_mul(ticks) {
            self.take();
        }
    }

    /// Takes the range, as the module's documentation tells, its range
    /// links taken first so its claim tells where. A claim that fails
    /// leaves it following, to stand by again.
    fn take(&self) {
        // [EXTENSION] RULES.md D3753. A claim with no address is a page
        // node's that restores the range, which no standby takes from it.
        if self.client.status().is_ok_and(|status| status.epoch > 0 && status.leader.is_empty()) {
            return;
        }
        let (target, through) = self.kept.1.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let kept = (Arc::clone(&self.kept.0), target, through);
        let replayed = Lsn(self.replayed.load(Ordering::Acquire));
        let link = match self.linked() {
            Ok(link) => link,
            Err(e) => {
                self.db.tell(&turborel::diagnostics::Event::Failed(e));
                return;
            }
        };
        let writer = match Writer::take_over(&self.db, &self.config, kept, (&wall(), replayed, &link)) {
            Ok(writer) => writer,
            Err(e) => {
                self.db.tell(&turborel::diagnostics::Event::Failed(e));
                return;
            }
        };
        if let Some(runtime) = &self.runtime
            && let Err(e) = writer.spread(runtime)
        {
            self.db.tell(&turborel::diagnostics::Event::Failed(e));
        }
        // Taken once, by the watch's one thread.
        let _first = self.taken.set(writer);
    }

    /// \[EXTENSION\] Takes its range links, at its hub if it takes parts,
    /// else listening at CLUSTER.LISTEN if it names an address, and gives the address its
    /// claim tells, empty if it takes none (RULES.md D3788). Taken once,
    /// so a claim tried again tells the same address.
    fn linked(&self) -> Result<String> {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(runtime) = &self.runtime else { return Ok(String::new()) };
        let hub = self.hub.get().filter(|_| self.follow.listen.is_some());
        let link = match (hub, &self.follow.listen) {
            (Some(_), Some(listen)) => listen.clone(),
            _ => self.config.link.clone(),
        };
        if links.is_none() && !link.is_empty() {
            let taken = match hub {
                Some(hub) => Links::on_hub(&self.db, &self.config, Arc::clone(hub), runtime)?,
                None => match Links::listen(&self.db, &self.config, runtime)? {
                    Some(taken) => taken,
                    None => return Ok(String::new()),
                },
            };
            *links = Some(taken);
        }
        Ok(link)
    }
}
