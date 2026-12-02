//! The nodes of a run of many groups, where each group's replicas live,
//! and the faults of a node (RULES.md D1880, D1881). A node hosts one
//! replica of several groups, so a node killed crashes all of them at
//! once, and a link cut between two nodes cuts every group's frames
//! between them. A partition takes one of four shapes: sides of two or
//! three nodes' sets, cut both ways; links cut one way at random; two
//! sides and a node between them that reaches both; and one node cut off.

use super::super::Rng;

/// Per mille of node pairs a one-way partition cuts.
const ONE_WAY: u32 = 300;
/// The shapes a partition takes.
const SHAPES: u64 = 4;

/// Where each group's replicas live, and each node's state.
#[derive(Debug)]
pub(super) struct Nodes {
    /// Of each group, the node of each replica, members then spares.
    pub(super) placement: Vec<Vec<usize>>,
    /// Of each node, the moment it is up again, 0 while up.
    down_until: Vec<u64>,
    /// Links cut, from a node to a node, until a moment.
    cuts: Vec<(usize, usize, u64)>,
    /// Nodes killed.
    pub(super) kills: u64,
    /// Partitions begun.
    pub(super) partitions: u64,
}

impl Nodes {
    /// `nodes` nodes and `groups` groups of `replicas` replicas each, each
    /// group's on distinct nodes chosen at random.
    pub(super) fn new(rng: &mut Rng, nodes: usize, (groups, replicas): (usize, usize)) -> Nodes {
        let placement = (0..groups)
            .map(|_| {
                let mut order: Vec<usize> = (0..nodes).collect();
                for i in (1..order.len()).rev() {
                    order.swap(i, rng.index(i + 1));
                }
                order.into_iter().cycle().take(replicas).collect()
            })
            .collect();
        Nodes { placement, down_until: vec![0; nodes], cuts: Vec::new(), kills: 0, partitions: 0 }
    }

    /// How many nodes.
    pub(super) fn count(&self) -> usize {
        self.down_until.len()
    }

    /// Whether node `node` is up at `now`.
    pub(super) fn up(&self, node: usize, now: u64) -> bool {
        self.down_until[node] <= now
    }

    /// Which nodes are up at `now`.
    pub(super) fn ups(&self, now: u64) -> Vec<bool> {
        (0..self.count()).map(|n| self.up(n, now)).collect()
    }

    /// Whether the link from `from` to `to` is cut at `now`.
    pub(super) fn cut(&self, from: usize, to: usize, now: u64) -> bool {
        self.cuts.iter().any(|(a, b, until)| *a == from && *b == to && *until > now)
    }

    /// The replicas node `node` hosts, as group and replica index.
    pub(super) fn hosted(&self, node: usize) -> Vec<(usize, usize)> {
        let mut hosted = Vec::new();
        for (group, nodes) in self.placement.iter().enumerate() {
            hosted.extend(nodes.iter().enumerate().filter(|(_, n)| **n == node).map(|(i, _)| (group, i)));
        }
        hosted
    }

    /// Kills node `node` at `now` for `moments`.
    pub(super) fn kill(&mut self, node: usize, now: u64, moments: u64) {
        self.down_until[node] = now + moments.max(1);
        self.kills += 1;
    }

    /// Every node up again at the next moment, and no link cut, as the
    /// calm begins.
    pub(super) fn heal(&mut self, now: u64) {
        for until in &mut self.down_until {
            *until = (*until).min(now + 1);
        }
        self.cuts.clear();
    }

    /// A partition of a shape at random, from `now` for `moments`. It
    /// gives the links it cuts, each one way.
    pub(super) fn partition(&mut self, rng: &mut Rng, now: u64, moments: u64) -> Vec<(usize, usize)> {
        let n = self.count();
        let side: Vec<usize> = match rng.below(SHAPES) {
            0 => (0..n).map(|_| rng.index(2)).collect(),
            1 => (0..n).map(|_| rng.index(3)).collect(),
            2 => {
                let bridge = rng.index(n);
                (0..n).map(|node| if node == bridge { usize::MAX } else { rng.index(2) }).collect()
            }
            _ => {
                let alone = rng.index(n);
                (0..n).map(|node| usize::from(node == alone)).collect()
            }
        };
        let one_way = rng.chance(ONE_WAY);
        let mut cut = Vec::new();
        for from in 0..n {
            for to in (0..n).filter(|to| *to != from) {
                let parted = side[from] != side[to] && side[from] != usize::MAX && side[to] != usize::MAX;
                if (one_way && rng.chance(ONE_WAY)) || (!one_way && parted) {
                    cut.push((from, to));
                }
            }
        }
        for &(from, to) in &cut {
            self.cuts.push((from, to, now + moments));
        }
        self.partitions += 1;
        cut
    }
}
