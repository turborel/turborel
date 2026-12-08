//! The range links of the simulated cluster, and each node's `Ranger`
//! (RULES.md D3788, D4231). A link is a pipe between two threads that run
//! in turn, never at once. The node sending waits while the branch's
//! thread on the other range answers, until that thread waits for its
//! next message or ends, so the threads serving branches add no order of
//! their own to the run's and a seed runs alike each time.
//!
//! A branch's thread may wait inside its database, as one told to commit
//! waits for the branches before it in the global order to be decided
//! (RULES.md D3777). While it does, the sender moves the world on as a
//! node waiting would, so a branch whose coordinator was killed asks its
//! anchor, learns its decision and lets the waiting one go.
//!
//! The seed cuts a link as a message is sent on it or as an answer comes
//! back, and kills a branch's node as it answers PREPARED.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::db::Database;
use turborel::error::Result;
use turborel::span::wire::PREPARED;
use turborel::span::{BranchLink, Hybrid, Point, Ranger};

use super::cluster::{Cluster, PATIENCE};
use super::world::{TICK, World, lost};

/// How long a sender waits before it looks again whether the branch's
/// thread waits for another branch's decision. It is how often it looks,
/// and decides nothing, as what it then does follows from the database's
/// branches alone.
const LOOK: Duration = Duration::from_millis(1);
/// The ticks a branch prepared with no link waits at most before it asks
/// its anchor again, a hundred, as CLUSTER.LOG_WAIT_MS's second.
const OUTCOME_TICKS: u32 = 100;

/// What a pipe carries, and whose turn it is.
#[derive(Default)]
struct Flow {
    /// The messages to the branch, not yet read.
    to_far: VecDeque<Vec<u8>>,
    /// The answers to the sender, not yet read.
    to_near: VecDeque<Vec<u8>>,
    /// Whether the branch's thread runs, the sender waiting.
    far_runs: bool,
    /// Whether the link was cut or closed.
    closed: bool,
    /// Whether the branch's thread ended.
    ended: bool,
}

/// \[TOOL\] A range link between the nodes `near` and `far`, numbered as
/// the cluster started them.
pub(super) struct Pipe {
    flow: Mutex<Flow>,
    turned: Condvar,
    /// The node that opened it, and the node serving its branch.
    pub(super) near: u64,
    pub(super) far: u64,
    /// The branch's node's database, which tells whether the branch waits.
    far_db: Database,
    thread: Mutex<Option<JoinHandle<()>>>,
    cluster: Weak<Cluster>,
}

impl Pipe {
    /// The pipe's flow, locked.
    fn flow(&self) -> MutexGuard<'_, Flow> {
        self.flow.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens a pipe from node `near` to node `far`'s database `db`, its
    /// branch served by `ranger`, and waits for the branch's thread to
    /// wait for the first message.
    pub(super) fn open(cluster: &Arc<Cluster>, (near, far): (u64, u64), db: &Database, ranger: Arc<SimRanger>) -> Arc<Pipe> {
        let flow = Flow { far_runs: true, ..Flow::default() };
        let (cluster_weak, far_db) = (Arc::downgrade(cluster), db.clone());
        let pipe = Arc::new(Pipe {
            flow: Mutex::new(flow),
            turned: Condvar::new(),
            near,
            far,
            far_db,
            thread: Mutex::default(),
            cluster: cluster_weak,
        });
        let (served, db) = (Arc::clone(&pipe), db.clone());
        let thread = std::thread::spawn(move || {
            let end = FarEnd(Arc::clone(&served));
            // How the branch ended is what the cluster's checks read after,
            // in its database, not here.
            let _ended = db.serve_branch(&end, &*ranger);
            let mut ended = served.flow();
            (ended.ended, ended.far_runs) = (true, false);
            served.turned.notify_all();
        });
        *pipe.thread.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread);
        pipe.await_far();
        pipe
    }

    /// Waits while the branch's thread runs. While it waits for another
    /// branch's decision, the world moves on a step at a time until that
    /// is decided.
    ///
    /// # Panics
    ///
    /// If the branch still waits after `PATIENCE` turns, the cluster
    /// described.
    fn await_far(&self) {
        let mut flow = self.flow();
        let mut turns = 0..PATIENCE;
        while flow.far_runs {
            if self.far_waits() {
                drop(flow);
                if let Some(cluster) = self.cluster.upgrade() {
                    if turns.next().is_none() {
                        // A pipe closed as a panic unwinds leaves its
                        // thread waiting.
                        if std::thread::panicking() {
                            return;
                        }
                        panic!("node {}'s branch waits for good\n{}", self.far, cluster.describe());
                    }
                    cluster.escape(self.far, &|| self.far_waits());
                }
                flow = self.flow();
                continue;
            }
            flow = self.turned.wait_timeout(flow, LOOK).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Whether a branch of the far database told to commit waits for
    /// another before it in the global order, as `Branches::deciding`
    /// waits.
    fn far_waits(&self) -> bool {
        let branches = self.far_db.prepared_branches();
        branches.iter().any(|told| {
            told.global.is_some_and(|g| {
                branches.iter().any(|other| {
                    other.name != told.name && other.time < g && other.global.is_none_or(|o| (o, &other.name) < (g, &told.name))
                })
            })
        })
    }

    /// Cuts the pipe, and waits for the branch's thread to end.
    pub(super) fn close(&self) {
        {
            let mut flow = self.flow();
            flow.closed = true;
            flow.far_runs = !flow.ended;
            self.turned.notify_all();
        }
        self.await_far();
        let thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(thread) = thread.filter(|_| !std::thread::panicking()) {
            // A branch's thread that panicked ended all the same; its
            // database's checks tell what it left.
            let _joined = thread.join();
        }
    }

    /// The pipe as `Cluster::describe` tells it.
    pub(super) fn described(&self) -> String {
        let flow = self.flow();
        format!("pipe {} to {} closed {} ended {} far runs {}", self.near, self.far, flow.closed, flow.ended, flow.far_runs)
    }

    /// Whether node `id` is alive, the cluster gone counting none.
    fn alive(&self, id: u64) -> bool {
        self.cluster.upgrade().is_some_and(|c| c.alive(id))
    }
}

/// \[TOOL\] The sender's end of a pipe.
pub(super) struct NearEnd(pub(super) Arc<Pipe>);

impl BranchLink for NearEnd {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        let pipe = &self.0;
        let cut = pipe.cluster.upgrade().is_some_and(|c| c.cuts());
        if cut || !pipe.alive(pipe.near) || !pipe.alive(pipe.far) || pipe.flow().closed {
            pipe.close();
            return Err(lost("the range link was cut"));
        }
        {
            let mut flow = pipe.flow();
            flow.to_far.push_back(message);
            flow.far_runs = true;
            pipe.turned.notify_all();
        }
        pipe.await_far();
        Ok(())
    }

    /// The next answer. The branch's thread waits for the next message
    /// whenever this is asked, so an answer not here is none to come,
    /// told as the link lost, as a link that never answers would be.
    fn recv(&self, _wait: Duration) -> Result<Option<Vec<u8>>> {
        let pipe = &self.0;
        pipe.await_far();
        let mut flow = pipe.flow();
        if !pipe.alive(pipe.near) {
            return Err(lost("the node is killed"));
        }
        if let Some(answer) = flow.to_near.pop_front() {
            return Ok(Some(answer));
        }
        let stalled = !flow.closed && !flow.ended;
        drop(flow);
        if stalled && let Some(cluster) = pipe.cluster.upgrade() {
            cluster.note_stall();
        }
        Err(lost("the range link answers nothing more"))
    }
}

impl Drop for NearEnd {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// The branch's end of a pipe, read on its thread.
struct FarEnd(Arc<Pipe>);

impl BranchLink for FarEnd {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        let pipe = &self.0;
        let cluster = pipe.cluster.upgrade();
        let mut flow = pipe.flow();
        if flow.closed || !pipe.alive(pipe.far) {
            return Err(lost("the range link was cut"));
        }
        if cluster.as_ref().is_some_and(|c| c.cuts()) {
            flow.closed = true;
            return Err(lost("the answer's range link was cut"));
        }
        let prepared = message.first() == Some(&PREPARED);
        flow.to_near.push_back(message);
        drop(flow);
        if prepared && let Some(cluster) = cluster {
            cluster.prepared_on(pipe.far);
        }
        Ok(())
    }

    fn recv(&self, _wait: Duration) -> Result<Option<Vec<u8>>> {
        let pipe = &self.0;
        let mut flow = pipe.flow();
        loop {
            if !pipe.alive(pipe.far) {
                return Err(lost("the node is killed"));
            }
            if let Some(message) = flow.to_far.pop_front() {
                return Ok(Some(message));
            }
            if flow.closed {
                return Err(lost("the range link was cut"));
            }
            flow.far_runs = false;
            pipe.turned.notify_all();
            flow = pipe.turned.wait(flow).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// \[TOOL\] The ranges and hybrid clock of one node of the simulated
/// cluster, the node numbered `node` writing `range`.
pub(super) struct SimRanger {
    pub(super) range: u64,
    pub(super) node: AtomicU64,
    pub(super) cluster: Weak<Cluster>,
    pub(super) world: Arc<World>,
    pub(super) clock: Hybrid,
}

impl Ranger for SimRanger {
    fn own(&self) -> u64 {
        self.range
    }

    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>> {
        let cluster = self.cluster.upgrade().ok_or_else(|| lost("the cluster is gone"))?;
        cluster.open(self.node.load(Ordering::Acquire), range)
    }

    fn now(&self) -> u64 {
        self.clock.now(super::super::super::clock::Clock::now(&*self.world))
    }

    fn saw(&self, at: u64) {
        self.clock.saw(at);
    }

    fn outcome_waits(&self) -> (Duration, Duration) {
        (TICK, TICK.saturating_mul(OUTCOME_TICKS))
    }

    fn reached(&self, point: Point) {
        if let Some(cluster) = self.cluster.upgrade() {
            cluster.reached(self.node.load(Ordering::Acquire), point);
        }
    }
}
