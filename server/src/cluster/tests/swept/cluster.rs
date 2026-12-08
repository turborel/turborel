//! The simulated cluster of one spanning database (RULES.md D3105, D3107,
//! D3788, D4231), a page node keeping three ranges and a compute node
//! writing each, over the world's log groups. A node killed stops at
//! once. Nothing it does after reaches a log, the page node or a range
//! link, and the run starts a node in its place, which claims its range
//! and takes up what its log holds, as a writer started on another
//! machine would.
//!
//! One thread runs it all, but the threads serving branches, each run
//! while the node that sent it a message waits (`links.rs`). The nodes
//! run their steps and their databases' jobs at each turn, in an order
//! the seed draws.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::db::Database;
use turborel::error::Result;
use turborel::span::{Bounds, BranchLink, Hybrid, Point, Ranger, TxnShown, TxnState};
use turborel::threads::JobPolicy;
use turborel::txn::LockWait;

use super::super::super::clock::Clock;
use super::super::super::compute::{ComputeConfig, ComputeNode};
use super::super::super::pages::{PageNode, PagesConfig};
use super::super::super::pages_target::PagesTarget;
use super::super::configured;
use super::links::{NearEnd, Pipe, SimRanger};
use super::world::{Pages, RANGES, TICK, World, client, lost};
use crate::replication::Ask;
use crate::settings::REPLICATION_TLS;

/// The turns a wait for the cluster to converge takes at most, a minute
/// of the world's time.
pub(super) const PATIENCE: u32 = 6_000;

/// \[TOOL\] What the seed injects, each per mille of its chances.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Faults {
    /// Of messages and answers on a range link, those whose link is cut.
    pub(super) cut: u32,
    /// Of the points a coordinator reaches as it commits, those it is
    /// killed at.
    pub(super) coordinator: u32,
    /// Of the branches that answer PREPARED, those whose node is killed
    /// as it answers.
    pub(super) participant: u32,
    /// A point the first coordinator to reach it is killed at, whatever
    /// the chance.
    pub(super) at: Option<Point>,
}

/// \[TOOL\] What a run did, counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// Coordinators killed, by the point they reached.
    pub(super) killed_at: BTreeMap<String, u64>,
    /// Nodes killed as their branch answered PREPARED.
    pub(super) participants: u64,
    /// Range links cut.
    pub(super) cuts: u64,
    /// Nodes started in the place of one killed.
    pub(super) restarts: u64,
    /// Range links that answered nothing to a message that asks an answer.
    pub(super) stalls: u64,
}

/// A compute node, as the run started it.
pub(super) struct Node {
    /// Its number, a new one for each start.
    pub(super) id: u64,
    pub(super) range: u64,
    pub(super) db: Database,
    compute: ComputeNode,
    alive: Arc<AtomicBool>,
    ranger: Arc<SimRanger>,
}

/// \[TOOL\] The cluster, as the module's documentation says.
pub(super) struct Cluster {
    me: Weak<Cluster>,
    pub(super) world: Arc<World>,
    pages: Arc<PageNode>,
    /// The database the page node tells its failures through.
    told: Database,
    /// Each range's newest node.
    nodes: Mutex<BTreeMap<u64, Arc<Node>>>,
    /// The nodes killed and not yet stopped.
    dead: Mutex<Vec<Arc<Node>>>,
    pipes: Mutex<Vec<Weak<Pipe>>>,
    /// The nodes the run's thread is within, or waits on, which a turn
    /// leaves alone.
    busy: Mutex<Vec<u64>>,
    /// The nodes whose branch's thread a sender waits on, which a turn
    /// steps but never stops.
    held: Mutex<Vec<u64>>,
    next: AtomicU64,
    faults: Mutex<Faults>,
    /// Whether the faults are injected now.
    faulting: AtomicBool,
    counts: Mutex<Counts>,
    /// Each range's bounds, told to each node started for it.
    bounds: Mutex<BTreeMap<u64, Bounds>>,
}

/// Adds `more` to `counted`.
fn count(counted: &mut u64, more: u64) {
    *counted = counted.saturating_add(more);
}

/// A lock's guard, poisoned or not.
fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Cluster {
    /// The cluster of `seed`, its page node keeping every range, no
    /// compute node started.
    pub(super) fn new(seed: u64, faults: Faults) -> Arc<Cluster> {
        let world = World::new(seed);
        let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("store"));
        let config = PagesConfig {
            listen: String::new(),
            ranges: RANGES.to_vec(),
            log_nodes: BTreeMap::new(),
            tick: TICK,
            log_wait: Duration::from_secs(10),
            keep_seconds: 3600,
            cache_bytes: 16 << 20,
            request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
            seed: None,
            records: None,
        };
        let always = Arc::new(AtomicBool::new(true));
        let clients = RANGES.iter().map(|r| (*r, client(&world, *r, &always))).collect();
        let pages = Arc::new(PageNode::stepped(store, config, clients));
        Arc::new_cyclic(|me| Cluster {
            me: Weak::clone(me),
            world,
            pages,
            told: configured(&[(REPLICATION_TLS, "OFF")]),
            nodes: Mutex::default(),
            dead: Mutex::default(),
            pipes: Mutex::default(),
            busy: Mutex::default(),
            held: Mutex::default(),
            next: AtomicU64::new(1),
            faults: Mutex::new(faults),
            faulting: AtomicBool::new(false),
            counts: Mutex::default(),
            bounds: Mutex::default(),
        })
    }

    /// Injects the faults from now, or stops.
    pub(super) fn fault(&self, on: bool) {
        self.faulting.store(on, Ordering::Release);
    }

    /// What the run did so far.
    pub(super) fn counts(&self) -> Counts {
        locked(&self.counts).clone()
    }

    /// Notes a range link that answered nothing.
    pub(super) fn note_stall(&self) {
        count(&mut locked(&self.counts).stalls, 1);
    }

    /// Whether the next message or answer's link is cut.
    pub(super) fn cuts(&self) -> bool {
        let cut = self.faulting.load(Ordering::Acquire) && self.world.chance(locked(&self.faults).cut);
        count(&mut locked(&self.counts).cuts, u64::from(cut));
        cut
    }

    /// Whether node `id` was started and is not killed.
    pub(super) fn alive(&self, id: u64) -> bool {
        let node = locked(&self.nodes).values().find(|n| n.id == id).cloned();
        node.is_some_and(|n| n.alive.load(Ordering::Acquire))
    }

    /// Range `range`'s newest node, if it is alive.
    pub(super) fn node(&self, range: u64) -> Option<Arc<Node>> {
        locked(&self.nodes).get(&range).filter(|n| n.alive.load(Ordering::Acquire)).cloned()
    }

    /// Kills node `id`, so nothing it does from now reaches anything.
    fn kill(&self, id: u64) {
        let node = locked(&self.nodes).values().find(|n| n.id == id).cloned();
        if let Some(node) = node.filter(|n| n.alive.swap(false, Ordering::AcqRel)) {
            locked(&self.dead).push(node);
        }
    }

    /// Node `id`, coordinating a commit, reached `point`, where it is
    /// killed as the faults say.
    pub(super) fn reached(&self, id: u64, point: Point) {
        if !self.faulting.load(Ordering::Acquire) {
            return;
        }
        let forced = {
            let mut faults = locked(&self.faults);
            let forced = faults.at == Some(point);
            if forced {
                faults.at = None;
            }
            forced
        };
        let chance = locked(&self.faults).coordinator;
        if forced || self.world.chance(chance) {
            count(locked(&self.counts).killed_at.entry(format!("{point:?}")).or_default(), 1);
            self.kill(id);
        }
    }

    /// Node `id`'s branch answered PREPARED, where it is killed as the
    /// faults say.
    pub(super) fn prepared_on(&self, id: u64) {
        let chance = locked(&self.faults).participant;
        if self.faulting.load(Ordering::Acquire) && self.world.chance(chance) {
            count(&mut locked(&self.counts).participants, 1);
            self.kill(id);
        }
    }

    /// A range link from node `from` to range `range`'s node.
    pub(super) fn open(&self, from: u64, range: u64) -> Result<Box<dyn BranchLink>> {
        let me = self.me.upgrade().ok_or_else(|| lost("the cluster is gone"))?;
        let far = self.node(range).filter(|_| self.alive(from)).ok_or_else(|| lost("no writer of the range is up"))?;
        if self.cuts() {
            return Err(lost("the range link was cut as it opened"));
        }
        let pipe = Pipe::open(&me, (from, far.id), &far.db, Arc::clone(&far.ranger));
        locked(&self.pipes).push(Arc::downgrade(&pipe));
        Ok(Box::new(NearEnd(pipe)))
    }

    /// Whether `done` comes true within `PATIENCE` turns.
    pub(super) fn eventually(&self, mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..PATIENCE {
            if done() {
                return true;
            }
            self.turn();
        }
        done()
    }

    /// Marks node `id` busy while `work` runs, so no turn within it steps
    /// the node or stops it.
    pub(super) fn within<T>(&self, id: u64, work: impl FnOnce() -> T) -> T {
        locked(&self.busy).push(id);
        let done = work();
        let mut busy = locked(&self.busy);
        if let Some(at) = busy.iter().rposition(|b| *b == id) {
            busy.remove(at);
        }
        done
    }

    /// Whether node `id` is busy.
    fn is_busy(&self, id: u64) -> bool {
        locked(&self.busy).contains(&id)
    }

    /// Whether a branch's thread on node `id` is waited on.
    fn is_held(&self, id: u64) -> bool {
        locked(&self.held).contains(&id)
    }

    /// A tick of the world, then the page node's step and jobs and each
    /// node's step and jobs that is not busy, from a first the seed draws,
    /// and the nodes killed stopped and started again.
    pub(super) fn turn(&self) {
        self.world.sleep(TICK);
        for step in self.steps() {
            step(self);
        }
        self.reap();
    }

    /// The steps of a turn, in the order the seed draws.
    fn steps(&self) -> Vec<fn(&Cluster)> {
        let all: [fn(&Cluster); 3] = [|c| c.pages.step(&c.told), |c| drop(c.pages.run_due()), Cluster::step_nodes];
        let first = usize::try_from(self.world.draw(3)).unwrap_or(0);
        (0..3).map(|at| all[first.wrapping_add(at).checked_rem(3).unwrap_or(0)]).collect()
    }

    /// Each node's step and jobs, but those busy. A node with branches
    /// prepared, or decisions kept awaiting a range (RULES.md D4299), is
    /// given its ranger again, which asks for the job that asks their
    /// decisions or whether they were learned, as a node's job thread runs
    /// it again after its wait.
    fn step_nodes(&self) {
        let nodes: Vec<Arc<Node>> = locked(&self.nodes).values().cloned().collect();
        for node in nodes.iter().filter(|n| n.alive.load(Ordering::Acquire) && !self.is_busy(n.id)) {
            // A node that stopped stays as it stopped.
            let _goes = node.compute.step();
            if !node.db.prepared_branches().is_empty() || awaits(node) {
                let ranger: Arc<dyn Ranger> = Arc::<SimRanger>::clone(&node.ranger);
                drop(node.db.set_ranger(Some(ranger)));
            }
            drop(node.db.run_due());
        }
    }

    /// While `waits`, as a branch's thread on node `far` waits for
    /// another's decision, turns the world a step at a time, looking again
    /// after each.
    pub(super) fn escape(&self, far: u64, waits: &dyn Fn() -> bool) {
        locked(&self.held).push(far);
        self.world.sleep(TICK);
        for step in self.steps() {
            if waits() {
                step(self);
            }
        }
        if waits() {
            self.reap();
        }
        let mut held = locked(&self.held);
        if let Some(at) = held.iter().rposition(|h| *h == far) {
            held.remove(at);
        }
    }

    /// Stops each node killed that is neither busy nor held, its links
    /// cut and the threads of their branches ended, and starts its range's
    /// node again.
    fn reap(&self) {
        let dead: Vec<Arc<Node>> = {
            let mut dead = locked(&self.dead);
            let (kept, free): (Vec<_>, Vec<_>) = dead.drain(..).partition(|n| self.is_busy(n.id) || self.is_held(n.id));
            *dead = kept;
            free
        };
        for node in dead {
            let pipes: Vec<Arc<Pipe>> = locked(&self.pipes).iter().filter_map(Weak::upgrade).collect();
            for pipe in pipes.iter().filter(|p| p.near == node.id || p.far == node.id) {
                pipe.close();
            }
            locked(&self.pipes).retain(|p| p.strong_count() > 0);
            node.compute.stop();
            let newest = locked(&self.nodes).get(&node.range).is_some_and(|n| n.id == node.id);
            if newest {
                count(&mut locked(&self.counts).restarts, 1);
                self.start(node.range);
            }
        }
    }

    /// Starts range `range`'s node once the page node keeps a checkpoint
    /// of it, its database told its ranges and bounds, and gives it.
    ///
    /// # Panics
    ///
    /// If the page node keeps none within `PATIENCE` turns, or the node
    /// does not start within as many.
    pub(super) fn start(&self, range: u64) -> Arc<Node> {
        let alive = Arc::new(AtomicBool::new(true));
        let asked: Arc<dyn Ask> =
            Arc::new(Pages { world: Arc::clone(&self.world), node: Arc::clone(&self.pages), alive: Arc::clone(&alive) });
        let pinned = self.eventually(|| PagesTarget::pin(range, std::slice::from_ref(&asked)).is_ok());
        assert!(pinned, "the page node keeps a checkpoint of range {range}: {:?}", self.pages.failure(range));
        let config = ComputeConfig {
            range,
            log_nodes: BTreeMap::new(),
            page_nodes: Vec::new(),
            address: format!("compute{range}:7400"),
            link: String::new(),
            tick: TICK,
            log_wait: TICK.saturating_mul(100),
            patience: Duration::from_secs(60),
            cache_bytes: 16 << 20,
            request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        };
        let clock: Arc<dyn Clock> = Arc::<World>::clone(&self.world);
        // The lock wait setting is logged, so it waits for the log as a
        // start does. A database whose log refused it takes no change
        // until it is opened again, so a refused one is started anew.
        let mut tries = 0..PATIENCE;
        let (db, compute) = loop {
            assert!(tries.next().is_some(), "range {range}'s node starts\n{}", self.describe());
            let db = configured(&[(REPLICATION_TLS, "OFF")]);
            db.set_job_policy(JobPolicy::Manual).unwrap();
            let logs = client(&self.world, range, &alive);
            match ComputeNode::stepped(&db, &config, (logs, vec![Arc::clone(&asked)]), &clock) {
                Ok(compute) if db.set_lock_wait(LockWait::NoWait).is_ok() => break (db, compute),
                Ok(compute) => compute.stop(),
                Err(_) => {}
            }
            self.turn();
        };
        let id = self.next.fetch_add(1, Ordering::AcqRel);
        let world = Arc::clone(&self.world);
        let ranger = Arc::new(SimRanger {
            range,
            node: AtomicU64::new(id),
            cluster: Weak::clone(&self.me),
            world,
            clock: Hybrid::new(range).unwrap(),
        });
        let node = Arc::new(Node { id, range, db, compute, alive, ranger });
        // A range's bounds are a record of its log (RULES.md D4190), so a
        // node started again over its checkpoint and log holds them. One
        // that does not is told them, which a fault may refuse, as the
        // turn that starts it cannot wait for its log groups.
        let bounds = locked(&self.bounds).get(&range).cloned();
        if let Some(bounds) = bounds.filter(|b| node.db.span_bounds().as_ref() != Some(b)) {
            drop(node.db.set_span_bounds(bounds));
        }
        let given: Arc<dyn Ranger> = Arc::<SimRanger>::clone(&node.ranger);
        node.db.set_ranger(Some(given)).unwrap();
        locked(&self.nodes).insert(range, Arc::clone(&node));
        node
    }

    /// Tells each range's node `bounds` and keeps them for the nodes
    /// started after.
    pub(super) fn bound(&self, bounds: Vec<Bounds>) {
        for b in bounds {
            let node = locked(&self.nodes).get(&b.range).cloned();
            if let Some(node) = node {
                self.give(&node, &b);
            }
            locked(&self.bounds).insert(b.range, b);
        }
    }

    /// Gives `node` `bounds`, a record of its log (RULES.md D4190), asked
    /// again under the log groups' faults until it holds them.
    fn give(&self, node: &Node, bounds: &Bounds) {
        let held = || node.db.span_bounds().as_ref() == Some(bounds) || node.db.set_span_bounds(bounds.clone()).is_ok();
        assert!(self.eventually(held), "range {} takes its bounds\n{}", bounds.range, self.describe());
    }

    /// Stops the faults and the losses of messages, and waits until the
    /// cluster settles, the log groups calm, every range's node alive, and
    /// no branch prepared on any, nor any decision kept awaiting a range
    /// (RULES.md D4299). Nor is any node's log failed, as such a
    /// node opens its database again in place at a later step, which ends
    /// the sessions the final reads began there. Whether it settled within
    /// `PATIENCE` turns.
    pub(super) fn settle(&self) -> bool {
        self.fault(false);
        self.world.stop_losing();
        self.eventually(|| {
            let nodes: Vec<Option<Arc<Node>>> = RANGES.iter().map(|r| self.node(*r)).collect();
            let up = nodes.iter().all(|n| n.as_ref().is_some_and(|n| n.db.prepared_branches().is_empty() && n.db.log_failure().is_none()));
            up && self.world.calm() && locked(&self.dead).is_empty() && self.kept().iter().all(|(_, kept)| *kept == 0)
        })
    }

    /// The branches prepared on each range's node, for a check that
    /// fails.
    pub(super) fn prepared(&self) -> Vec<(u64, usize)> {
        RANGES.iter().map(|r| (*r, self.node(*r).map_or(0, |n| n.db.prepared_branches().len()))).collect()
    }

    /// The decisions kept on each range's node awaiting a range that has not
    /// said it learned them.
    pub(super) fn kept(&self) -> Vec<(u64, usize)> {
        RANGES.iter().map(|r| (*r, self.node(*r).map_or(0, |n| kept_awaiting(&n)))).collect()
    }

    /// Each transaction over ranges a range shows rolled back while another
    /// shows it committed, or keeps its decision, by its name and that
    /// range. Each range remembers the last that ended there.
    pub(super) fn torn(&self) -> Vec<(Vec<u8>, u64)> {
        let shown: Vec<(u64, TxnShown)> = RANGES
            .iter()
            .filter_map(|r| self.node(*r).map(|n| (*r, n.db.transactions_over_ranges())))
            .flat_map(|(r, all)| all.into_iter().map(move |t| (r, t)))
            .collect();
        let committed = |name: &[u8]| shown.iter().any(|(_, t)| t.name == name && matches!(t.state, TxnState::Committed | TxnState::Kept));
        shown.iter().filter(|(_, t)| t.state == TxnState::RolledBack && committed(&t.name)).map(|(r, t)| (t.name.clone(), *r)).collect()
    }

    /// Each range's node and the branches prepared on it, for a check
    /// that fails.
    pub(super) fn describe(&self) -> String {
        let nodes: Vec<Arc<Node>> = locked(&self.nodes).values().cloned().collect();
        // The transactions a decision is kept for, shown on every range.
        let kept: Vec<Vec<u8>> =
            nodes.iter().flat_map(|n| n.db.transactions_over_ranges()).filter(|t| t.state == TxnState::Kept).map(|t| t.name).collect();
        let each = |n: &Arc<Node>| {
            let branches: Vec<String> =
                n.db.prepared_branches().iter().map(|b| format!("{:02x?} at {} told {:?}", b.name, b.time, b.global)).collect();
            let alive = n.alive.load(Ordering::Acquire);
            let shown: Vec<String> =
                n.db.transactions_over_ranges()
                    .iter()
                    .filter(|t| !matches!(t.state, TxnState::Committed | TxnState::RolledBack) || kept.contains(&t.name))
                    .map(|t| {
                        let (name, state, anchor) = (t.name.get(8..).unwrap_or_default(), t.state, t.anchor);
                        format!(
                            "{name:02x?} {state:?} anchor {anchor} awaiting {:?} ranges {:?} prepared {:?} global {:?} age {:?}",
                            t.awaiting, t.ranges, t.prepared, t.global, t.age_ms
                        )
                    })
                    .collect();
            let jobs: Vec<String> = n.db.jobs().iter().filter(|j| j.label.contains("branch")).map(|j| format!("{j:?}")).collect();
            format!(
                "range {} node {} alive {alive} log failed {:?} login {:?} prepared [{}] jobs {jobs:?}\nshown [{}]",
                n.range,
                n.id,
                n.db.log_failure().map(|e| e.msg),
                n.db.login_service().map_err(|e| e.msg),
                branches.join(", "),
                shown.join(", ")
            )
        };
        let pipes: Vec<String> = locked(&self.pipes).iter().filter_map(Weak::upgrade).map(|p| p.described()).collect();
        let dead: Vec<u64> = locked(&self.dead).iter().map(|n| n.id).collect();
        let (busy, held) = (locked(&self.busy).clone(), locked(&self.held).clone());
        format!(
            "{}\n{}\ndead {dead:?} busy {busy:?} held {held:?}",
            nodes.iter().map(each).collect::<Vec<_>>().join("\n"),
            pipes.join("\n")
        )
    }

    /// Whether the page node replayed range `range` at least once.
    pub(super) fn replayed(&self, range: u64) -> bool {
        self.pages.replayed(range).is_some()
    }

    /// Stops every node and the page node.
    pub(super) fn stop(&self) {
        let nodes: Vec<Arc<Node>> = locked(&self.nodes).values().cloned().collect();
        let pipes: Vec<Arc<Pipe>> = locked(&self.pipes).iter().filter_map(Weak::upgrade).collect();
        for pipe in &pipes {
            pipe.close();
        }
        for node in nodes {
            node.compute.stop();
        }
        self.pages.stop();
    }
}

/// The decisions `node` keeps awaiting a range that has not said it
/// learned them.
fn kept_awaiting(node: &Node) -> usize {
    node.db.transactions_over_ranges().iter().filter(|t| t.state == TxnState::Kept && !t.awaiting.is_empty()).count()
}

/// Whether `node` keeps a decision awaiting a range.
fn awaits(node: &Node) -> bool {
    kept_awaiting(node) > 0
}
