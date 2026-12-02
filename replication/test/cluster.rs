//! Many groups on many nodes in the deterministic simulator of
//! `turborel-test-support`, under one seed (RULES.md D1880 to D1884). It
//! runs many seeds, each a run of node kills, partitions of any shape,
//! clocks skewed past the maximum offset, members changed and primacy
//! handed over, with a toy store's transactions over each group's log, a
//! page service whose shards are lost and made again from a store that
//! dies at its changes, and page transfers lost, doubled and reordered.
//! A failure names its seed, which makes the run again.

use std::ops::Range;
use std::sync::Arc;

use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::{ClusterPlan, ClusterReport, cluster_plan, simulate_cluster};

use crate::common::make_vr;

/// The seeds run. They are bounded, so `verify` stays quick.
const SEEDS: Range<u64> = 0..12;
/// The seeds of the page service's sweep, others than the first's.
const PAGE_SEEDS: Range<u64> = 100..106;

/// Runs `seeds` of `plan`, and fails naming every seed that failed.
fn sweep(plan: &ClusterPlan, seeds: Range<u64>) -> Vec<ClusterReport> {
    let make: Make = Arc::new(make_vr);
    let mut reports = Vec::new();
    let mut failures = Vec::new();
    for seed in seeds {
        match simulate_cluster(seed, plan, &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    reports
}

/// Verifies: [DESIGN] RULES.md D1880, D1881, D1884 [VRR §8.1]. Four groups
/// of three, with a spare each, on five nodes, through node kills at any
/// moment, partitions of every shape, clocks moved up to and past the
/// maximum offset, frames lost, doubled and reordered, members changed and
/// primacy handed over, replicas made again at new addresses and groups
/// stalled whole. Each group stays safe and converges, and its
/// transactions' history shows no anomaly. Nodes past the offset stop
/// serving and none is left stopped once the clocks are set right. Each
/// kind of fault is met in most seeds.
#[test]
fn many_groups_on_many_nodes_stay_safe_and_converge() {
    let reports = sweep(&cluster_plan(), SEEDS);
    let all = |f: fn(&ClusterReport) -> bool| reports.iter().filter(|r| f(r)).count();
    let most = |met: usize| met * 4 >= reports.len() * 3;
    assert!(most(all(|r| r.kills > 0)) && most(all(|r| r.partitions > 0)) && most(all(|r| r.skews > 0)), "faults hardly met");
    assert!(all(|r| r.stops > 0) > 0, "no node ever stopped for its clock");
    assert!(all(|r| r.groups.iter().any(|g| g.epochs > 0 && g.handed_over > 0)) > 0, "no group changed members and hands");
    assert!(all(|r| r.groups.iter().any(|g| g.stalls > 0)) > 0, "no group stalled");
    assert!(reports.iter().all(|r| r.committed > 100 && r.groups.iter().all(|g| g.crashes > 0)), "{reports:?}");
}

/// Verifies: [DESIGN] RULES.md D1882, D1883. The page service's shards
/// are lost with their nodes and by themselves, and made again from the
/// store, which dies at its changes and fails its reads a while. Every
/// page asked for at a position is its true version there, every page a
/// node is sent is a true version and never takes the node's copy back,
/// and after the calm every shard holds its pages' newest versions.
#[test]
fn pages_are_served_true_through_lost_shards_and_a_dying_store() {
    let reports = sweep(&cluster_plan(), PAGE_SEEDS);
    assert!(reports.iter().all(|r| r.shards.0 > 0 && r.shards.1 > 0 && r.pages.0 > 0 && r.pages.1 > 0), "{reports:?}");
    assert!(reports.iter().any(|r| r.store.0 > 0), "the store never died");
}

/// Verifies: [DESIGN] RULES.md D1880, R-TEST-5. A run of many groups is
/// made again exactly from its seed, every group's and every stand-in's
/// generator split from it in one order, and another seed makes another.
#[test]
fn a_seed_makes_its_cluster_run_again() {
    let make: Make = Arc::new(make_vr);
    let plan = cluster_plan();
    let first = simulate_cluster(5, &plan, &make).unwrap();
    assert_eq!(simulate_cluster(5, &plan, &make).unwrap(), first);
    assert_ne!(simulate_cluster(6, &plan, &make).unwrap(), first);
}
