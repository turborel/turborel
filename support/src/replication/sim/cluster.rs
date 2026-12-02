//! \[TOOL\] A run of many groups on many nodes under one seed (RULES.md
//! D1880 to D1884). Each group is a run of the simulator as `sim.rs`
//! makes one, its replicas on nodes of the cluster (`cluster/nodes.rs`),
//! and every fault of a node falls on every replica it hosts. Nodes are
//! killed at any moment and come back. Partitions of any shape cut the
//! links between nodes, each one way. Clocks are skewed, up to the
//! maximum offset and past it, and replicas tick with their nodes' clocks
//! (`cluster/clock.rs`). Within each group frames are still lost,
//! doubled and reordered, disks fail, members change and the primacy is
//! handed over.
//!
//! Beside the groups run stand-ins of what later work packages build. A
//! toy store's transactions are each group's records (`cluster/txns.rs`),
//! a page service follows the logs in shards that are lost and made
//! again from a store in its fault mode (`cluster/pages.rs`,
//! `cluster/store.rs`), and pages are transferred between nodes by a
//! post that loses, doubles and reorders them (`cluster/transfers.rs`).
//!
//! Every generator is split from the run's seed in one order, and nothing
//! runs on another thread or reads a clock, so a run is made again
//! exactly from its seed. After the calm every group must have converged,
//! its history must show no anomaly, every shard must hold its pages'
//! newest versions, and no node may be left stopped by its clock.

mod clock;
mod nodes;
mod pages;
mod post;
mod store;
mod transfers;
mod txns;

use self::clock::Clocks;
use self::nodes::Nodes;
use self::pages::{Chances, Pages};
use self::store::SimStore;
use self::transfers::Transfers;
use self::txns::{Client, Truth};
use super::super::group::Make;
use super::{
    CHECKPOINTS, Models, Plan, Report, Rng, Runner, Violation, Weather, checkpoint, converged, hand_over, reconfigure, serving_primary,
};
use crate::history::check;

/// The faults of the cluster, as chances per mille a moment.
#[derive(Debug, Clone, Copy)]
pub struct ClusterFaults {
    /// That a node up is killed.
    pub kill: u32,
    /// The most moments a node killed stays down.
    pub down_moments: u64,
    /// That a partition begins.
    pub partition: u32,
    /// The most moments a partition stands.
    pub partition_moments: u64,
    /// That a node's clock is moved.
    pub skew: u32,
    /// Per mille of the clocks moved that go past the maximum offset.
    pub past: u32,
    /// The maximum offset of the clocks, in milliseconds.
    pub max_offset_ms: u64,
    /// That a shard of the page service is lost by itself.
    pub shard_loss: u32,
    /// Per mille of the store's changes at which it dies, and of moments at
    /// which its reads begin to fail.
    pub store_death: u32,
    /// The most moments the store stays dead or fails its reads.
    pub store_down: u64,
    /// The chances of the page transfers' post.
    pub transfers: Weather,
}

/// What a run of many groups is.
#[derive(Debug, Clone, Copy)]
pub struct ClusterPlan {
    /// Nodes.
    pub nodes: u32,
    /// Groups.
    pub groups: u32,
    /// Each group's plan. Its own crashes and partitions are best left
    /// off, as the nodes' make them.
    pub group: Plan,
    /// Shards of each group's pages.
    pub shards: u64,
    /// Per mille a moment that a group's primary takes a transaction.
    pub txn: u32,
    /// Per mille a moment that a shard saves what it holds.
    pub save: u32,
    /// Per mille a moment that a page of a group is asked for, and that a
    /// node asks another for a page.
    pub ask: u32,
    /// The cluster's faults.
    pub faults: ClusterFaults,
}

/// What a run of many groups did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClusterReport {
    /// Each group's report.
    pub groups: Vec<Report>,
    /// Nodes killed.
    pub kills: u64,
    /// Partitions begun.
    pub partitions: u64,
    /// Clocks moved.
    pub skews: u64,
    /// Times a node stopped serving for its clock.
    pub stops: u64,
    /// Transactions committed, across the groups.
    pub committed: usize,
    /// Shards lost, and made again.
    pub shards: (u64, u64),
    /// Times the store died, and its changes kept.
    pub store: (u64, u64),
    /// Pages served at a position, and images kept by nodes.
    pub pages: (u64, u64),
}

/// A plan of five nodes and four groups of three, with a spare each, so
/// members change, in 2000 moments of faults and 1500 calm.
pub fn cluster_plan() -> ClusterPlan {
    let mut group = super::plans::three();
    group.spares = 1;
    group.faulty = 2000;
    group.calm = 1500;
    group.faults.crash = 0;
    group.faults.partition = 0;
    group.faults.reconfigure = 2;
    group.faults.hand_over = 2;
    group.faults.moved = 500;
    (group.faults.stall, group.faults.stall_moments) = (1, 100);
    let transfers = Weather { drop: 100, duplicate: 50, delay: 10, late: 20, late_delay: 200 };
    let faults = ClusterFaults {
        kill: 2,
        down_moments: 80,
        partition: 2,
        partition_moments: 300,
        skew: 3,
        past: 300,
        max_offset_ms: 50,
        shard_loss: 2,
        store_death: 20,
        store_down: 100,
        transfers,
    };
    ClusterPlan { nodes: 5, groups: 4, group, shards: 2, txn: 300, save: 30, ask: 300, faults }
}

/// A group of the run.
struct Group {
    runner: Runner<Models>,
    rng: Rng,
    client: Client,
    /// The records committed before the calm, and those appended.
    calm_from: Option<(usize, u64)>,
}

/// Everything of the run beside the groups.
struct Cluster {
    seed: u64,
    plan: ClusterPlan,
    nodes: Nodes,
    clocks: Clocks,
    store: SimStore,
    pages: Pages,
    transfers: Transfers,
    truths: Vec<Truth>,
    /// The generators of the faults and of the stand-ins.
    faults: Rng,
    others: Rng,
    skews: u64,
}

/// Runs `plan` from `seed`, each replica made by `make`.
///
/// # Errors
///
/// The first violation found, naming the seed and the moment.
pub fn simulate_cluster(seed: u64, plan: &ClusterPlan, make: &Make) -> Result<ClusterReport, Violation> {
    let mut rng = Rng::new(seed);
    let (n, g) = (usize::try_from(plan.nodes).unwrap(), usize::try_from(plan.groups).unwrap());
    let replicas = usize::try_from(plan.group.replicas + plan.group.spares).unwrap();
    let nodes = Nodes::new(&mut rng.split(1), n, (g, replicas));
    let clocks = Clocks::new(&mut rng.split(2), n, plan.faults.max_offset_ms, plan.faults.transfers.delay.max(1));
    let store = SimStore::new(rng.split(3), plan.faults.store_death, plan.faults.store_down);
    let pages = Pages::new(&mut rng.split(4), (g, plan.shards, n));
    let mut groups = Vec::new();
    let mut truths = Vec::new();
    for group in 0..g {
        let mut own = rng.split(u64::try_from(group).unwrap() + 10);
        let runner = Runner::plugged(own.bits(), plan.group, (make, Models::default()), None)?;
        let client = Client::new(group, own.split(1));
        truths.push(Truth::new(client.initial()));
        groups.push(Group { runner, rng: own, client, calm_from: None });
    }
    let (faults, others) = (rng.split(5), rng.split(6));
    let transfers = Transfers::new(n, plan.faults.transfers);
    let mut c = Cluster { seed, plan: *plan, nodes, clocks, store, pages, transfers, truths, faults, others, skews: 0 };
    let end = plan.group.faulty + plan.group.calm;
    for now in 0..end {
        c.moment(now, &mut groups)?;
    }
    c.finish(&mut groups)
}

impl Cluster {
    /// The violation `why`, at `now`.
    fn fail(&self, now: u64, why: &str) -> Violation {
        format!("cluster seed {}, moment {now}: {why}", self.seed)
    }

    /// One moment of every group and every stand-in.
    fn moment(&mut self, now: u64, groups: &mut [Group]) -> Result<(), Violation> {
        let faulty = now < self.plan.group.faulty;
        if faulty {
            self.node_faults(now, groups)?;
        } else if now == self.plan.group.faulty {
            self.calm(now, groups);
        }
        for (index, group) in groups.iter_mut().enumerate() {
            let stopped: Vec<bool> = self.nodes.placement[index].iter().map(|node| self.clocks.stopped(*node)).collect();
            group.moment(&self.plan, &stopped)?;
            self.truths[index].follow(group.runner.world().committed_log());
        }
        let up = self.nodes.ups(now);
        for node in (0..up.len()).filter(|n| !up[*n]) {
            self.clocks.down(node);
            self.transfers.down(node);
        }
        self.store.moment(now, faulty);
        let chances = Chances { loss: self.plan.faults.shard_loss, save: self.plan.save, ask: self.plan.ask };
        let nodes = &self.nodes;
        let cut = |a: usize, b: usize| nodes.cut(a, b, now);
        let checked = self
            .pages
            .moment(&mut self.others, (&self.truths, &up), &mut self.store, (chances, faulty))
            .and_then(|()| {
                self.transfers.moment(&mut self.others, (now, self.plan.ask), (&self.pages, &self.truths), (&mut self.clocks, &up, &cut))
            })
            .and_then(|()| self.clocks.moment(&mut self.others, now, (&up, &cut)));
        checked.map_err(|why| self.fail(now, &why))
    }

    /// The nodes' faults of a moment: kills, a partition, a clock moved.
    fn node_faults(&mut self, now: u64, groups: &mut [Group]) -> Result<(), Violation> {
        let f = self.plan.faults;
        for node in 0..self.nodes.count() {
            if self.nodes.up(node, now) && self.faults.chance(f.kill) {
                let down = self.faults.between(1, f.down_moments);
                self.nodes.kill(node, now, down);
                for (group, replica) in self.nodes.hosted(node) {
                    groups[group].runner.crash_for(replica, down)?;
                }
            }
        }
        if self.faults.chance(f.partition) {
            let moments = self.faults.between(1, f.partition_moments);
            let cut = self.nodes.partition(&mut self.faults, now, moments);
            for (group, placed) in self.nodes.placement.iter().enumerate() {
                let pairs: Vec<(usize, usize)> = cut.iter().flat_map(|link| replicas_between(placed, *link)).collect();
                let mut world = groups[group].runner.world();
                for (i, j) in pairs {
                    world.cut(i, j, moments);
                }
            }
        }
        if self.faults.chance(f.skew) {
            let node = self.faults.index(self.nodes.count());
            let past = self.faults.chance(f.past);
            let period = self.clocks.skew(&mut self.faults, node, (past, self.plan.group.tick_moments));
            for (group, replica) in self.nodes.hosted(node) {
                groups[group].runner.world().skew(replica, period);
            }
            self.skews += 1;
        }
        Ok(())
    }

    /// The calm begins. Nodes come up, links are mended, clocks set right
    /// and ticking as they should, and the post made reliable.
    fn calm(&mut self, now: u64, groups: &mut [Group]) {
        self.nodes.heal(now);
        self.clocks.set_right();
        self.transfers.calm();
        let tick = self.plan.group.tick_moments;
        for group in groups.iter_mut() {
            let count = group.runner.world().replicas();
            for replica in 0..count {
                group.runner.world().skew(replica, tick);
            }
        }
    }

    /// The end. Each group converged, and its history shows no anomaly.
    /// Every shard holds its pages' newest versions, and no node stops.
    fn finish(mut self, groups: &mut [Group]) -> Result<ClusterReport, Violation> {
        let mut report = ClusterReport::default();
        for (index, group) in groups.iter_mut().enumerate() {
            let (before, appended) = group.calm_from.unwrap_or((0, 0));
            report.groups.push(converged(&mut group.runner, (before, appended))?);
            self.truths[index].follow(group.runner.world().committed_log());
            let checked = check(&group.client.history(&self.truths[index]));
            if !checked.forbidden.is_empty() {
                return Err(self.fail(self.plan.group.faulty + self.plan.group.calm, &format!("group {index}: {}", checked.report())));
            }
            report.committed += self.truths[index].txns.len();
        }
        let end = self.plan.group.faulty + self.plan.group.calm;
        self.pages.finish(&self.truths).and_then(|()| self.clocks.finish()).map_err(|why| self.fail(end, &why))?;
        report.kills = self.nodes.kills;
        report.partitions = self.nodes.partitions;
        report.skews = self.skews;
        report.stops = self.clocks.stops;
        report.shards = (self.pages.losses, self.pages.remade);
        report.store = (self.store.deaths, self.store.changes);
        report.pages = (self.pages.served, self.transfers.kept);
        Ok(report)
    }
}

/// The replica pairs of a group placed on `placed` whose frames the cut
/// from node `a` to node `b` stops.
fn replicas_between(placed: &[usize], (a, b): (usize, usize)) -> Vec<(usize, usize)> {
    let on = |node: usize| placed.iter().enumerate().filter(move |(_, n)| **n == node).map(|(i, _)| i);
    on(a).flat_map(|i| on(b).map(move |j| (i, j))).collect()
}

impl Group {
    /// One moment of the group, if its run is not over. Its primary takes
    /// a transaction unless its node stopped for its clock, a replica
    /// checkpoints, and while faulty its members change and its primacy is
    /// handed over.
    fn moment(&mut self, plan: &ClusterPlan, stopped: &[bool]) -> Result<(), Violation> {
        if self.runner.world().over() {
            return Ok(());
        }
        if self.runner.world().calm() && self.calm_from.is_none() {
            let mut world = self.runner.world();
            let from = (world.committed_log().len(), world.report().appended);
            drop(world);
            self.calm_from = Some(from);
        }
        self.runner.moment()?;
        let now = self.runner.world().now();
        if plan.group.appending(now) && self.rng.chance(plan.txn) {
            self.transact(stopped)?;
        }
        if self.rng.chance(CHECKPOINTS) {
            checkpoint(&mut self.runner, &mut self.rng);
        }
        let calm = self.runner.world().calm();
        if !calm && self.rng.chance(plan.group.faults.reconfigure) {
            reconfigure(&mut self.runner, &mut self.rng)?;
        }
        if !calm && self.rng.chance(plan.group.faults.hand_over) {
            let to = self.rng.index(self.runner.world().replicas());
            hand_over(&mut self.runner, to)?;
        }
        Ok(())
    }

    /// The group's primary appends its client's next transaction, unless
    /// none serves or its node stopped for its clock.
    fn transact(&mut self, stopped: &[bool]) -> Result<(), Violation> {
        let Some((index, _)) = serving_primary(&self.runner) else { return Ok(()) };
        if stopped.get(index).copied().unwrap_or(false) {
            return Ok(());
        }
        let (Some(driver), Some(model)) = (self.runner.driver(index), self.runner.host.model(index)) else { return Ok(()) };
        let record = self.client.record();
        self.runner.world().report().appended += 1;
        match driver.log().append(&record) {
            Ok(at) => model.hold(at, record).map_err(|e| self.runner.world().fail(&format!("replica {}: {e}", index + 1))),
            // Its disk failed as it persisted the record, so the next
            // moment crashes it. The transaction's outcome is unknown.
            Err(_) => Ok(()),
        }
    }
}
