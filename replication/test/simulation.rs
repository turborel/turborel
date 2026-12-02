//! VR in the deterministic simulator of `turborel-test-support`. It runs
//! many seeds, each a run of faults at random, checked throughout and then
//! for convergence. A failure names its seed, which makes the run again.

use std::ops::Range;
use std::sync::Arc;

use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::plans;
use turborel_test_support::replication::sim::{Plan, Report, simulate};

use crate::common::make_vr;

/// The seeds run of each plan. They are bounded, so `verify` stays quick.
/// Longer sweeps take more (`cargo xtask simulate`).
const SEEDS_OF_THREE: Range<u64> = 0..300;
const SEEDS_OF_FIVE: Range<u64> = 0..100;
const SEEDS_OF_STORMS: Range<u64> = 1000..1100;
const SEEDS_OF_MOVES: Range<u64> = 2000..2200;
/// The seeds of the plan stalling the whole group.
const SEEDS_OF_STALLS: Range<u64> = 3000..3200;
/// The seeds of the plans slowing disks.
const SEEDS_OF_SLOW_DISKS: Range<u64> = 4000..4200;
const SEEDS_OF_SLOW_STORMS: Range<u64> = 5000..5200;

/// Runs `seeds` of `plan`, and fails naming every seed that failed.
fn sweep(plan: &Plan, seeds: Range<u64>) -> Vec<Report> {
    let make: Make = Arc::new(make_vr);
    let mut reports = Vec::new();
    let mut failures = Vec::new();
    for seed in seeds {
        match simulate(seed, plan, &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    reports
}

/// Verifies: [DESIGN] RULES.md D57 [VRR §8.1]. Groups of three meet frames
/// delayed, lost, duplicated and reordered, partitions, crashes and
/// restarts, and slow disks losing writes not yet durable and failing.
/// Committed records are never lost or reordered across view changes. At
/// most one primary serves each view, the one it names. A record in doubt
/// is resolved as the log decided. Once the faults stop, every replica's
/// database converges on the committed log.
#[test]
fn groups_of_three_stay_safe_and_converge() {
    let reports = sweep(&plans::three(), SEEDS_OF_THREE);
    let changed = reports.iter().filter(|r| r.view > 0).count();
    let crashed = reports.iter().filter(|r| r.crashes > 0).count();
    let doubted = reports.iter().filter(|r| r.outcomes > 0).count();
    assert!(changed > 0 && crashed > 0 && doubted > 0, "faults hardly met: {changed} {crashed} {doubted}");
    assert!(reports.iter().all(|r| r.committed > 0));
}

/// Verifies: [DESIGN] RULES.md D57 [VRR §8.1]. The same of groups of five,
/// whose quorums are three.
#[test]
fn groups_of_five_stay_safe_and_converge() {
    sweep(&plans::five(), SEEDS_OF_FIVE);
}

/// Verifies: [DESIGN] RULES.md D57 [VRR §8.1]. The same through storms. A
/// quarter of frames lost, a tenth twice, partitions and crashes several
/// times as often, a disk failing on one write in a hundred.
#[test]
fn groups_stay_safe_through_storms() {
    sweep(&plans::storm(), SEEDS_OF_STORMS);
}

/// Verifies: [DESIGN] RULES.md D1621 [VRR §8.1]. The same of groups of
/// three whose members, crashed, are each made again at a new address, the
/// old one dropping every packet. The others' links to such a member are
/// lost until each is found dead and made again, as the server's
/// transport does it, the member's name resolved afresh.
#[test]
fn groups_whose_members_move_stay_safe_and_converge() {
    let reports = sweep(&plans::moving(), SEEDS_OF_MOVES);
    assert!(reports.iter().filter(|r| r.crashes > 0).count() > 100, "members hardly moved");
}

/// Verifies: [DESIGN] RULES.md D1624, D1423 [VRR §4.2]. Groups of three
/// whose whole group stalls, up to three view timeouts at a time, with
/// nothing else going wrong, keep their first view through every stall and
/// commit on. Regression test (R-TEST-7). A replica counted the ticks it
/// missed in a stall as its primary's silence, so a stall longer than a
/// view timeout had every backup give a healthy primary up.
#[test]
fn groups_stalled_whole_keep_their_view() {
    let reports = sweep(&plans::stalling(), SEEDS_OF_STALLS);
    assert!(reports.iter().filter(|r| r.stalls > 0).count() > 150, "groups hardly stalled");
    let changed: Vec<(u64, u64)> = SEEDS_OF_STALLS.zip(&reports).filter(|(_, r)| r.view != 0).map(|(seed, r)| (seed, r.view)).collect();
    assert!(changed.is_empty(), "the seeds and last views of the groups that changed views: {changed:?}");
    assert!(reports.iter().all(|r| r.committed > 0), "every group commits");
}

/// Verifies: [DESIGN] RULES.md D1635, D1620 [VRR §4.2]. Groups of three
/// whose disks turn slow, up to three view timeouts at a time, each sync of
/// a journal waiting as long and its writes durable only after, with
/// nothing else going wrong, keep their first view and commit on. Each
/// driver's journal is made durable on a job apart from its ticks, as its
/// node's jobs run it, so a primary whose disk is slow still sends its
/// heartbeats. Regression test (R-TEST-7). The job taking a driver's ticks
/// synced its journal too, so a primary writing on a slow disk sent no
/// heartbeat for longer than a view timeout, and its backups gave it up.
#[test]
fn groups_on_slow_disks_keep_their_view() {
    let reports = sweep(&plans::slowing(), SEEDS_OF_SLOW_DISKS);
    assert!(reports.iter().filter(|r| r.slowed > 0).count() > 150, "disks hardly slowed");
    let changed: Vec<(u64, u64)> = SEEDS_OF_SLOW_DISKS.zip(&reports).filter(|(_, r)| r.view != 0).map(|(seed, r)| (seed, r.view)).collect();
    assert!(changed.is_empty(), "the seeds and last views of the groups that changed views: {changed:?}");
    assert!(reports.iter().all(|r| r.committed > 0), "every group commits");
}

/// Verifies: [DESIGN] RULES.md D1635, D57 [VRR §8.1]. The same of groups of
/// three meeting the faults of `groups_of_three_stay_safe_and_converge`
/// besides, a crash losing the writes a slow disk had not yet made
/// durable. Committed records are never lost or reordered, and once the
/// faults stop every database converges on the committed log.
#[test]
fn groups_on_slow_disks_stay_safe_through_faults() {
    let reports = sweep(&plans::slowing_storm(), SEEDS_OF_SLOW_STORMS);
    assert!(reports.iter().filter(|r| r.slowed > 0 && r.crashes > 0).count() > 100, "slow disks hardly met crashes");
}

/// Verifies: [DESIGN] RULES.md D57, R-TEST-5. A run is made again exactly
/// from its seed.
#[test]
fn a_seed_makes_its_run_again() {
    let make: Make = Arc::new(make_vr);
    let first = simulate(7, &plans::three(), &make).unwrap();
    assert_eq!(simulate(7, &plans::three(), &make).unwrap(), first);
    assert_ne!(simulate(8, &plans::three(), &make).unwrap(), first);
}
