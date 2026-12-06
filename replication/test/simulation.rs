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
const SEEDS_OF_SLOW_DISKS: Range<u64> = 8000..8200;
const SEEDS_OF_SLOW_STORMS: Range<u64> = 9000..9200;
/// The seeds of each plan of mixed builds.
const SEEDS_OF_MIXED: Range<u64> = 4000..4200;
/// The seeds of the plans of lapsed primaries and of deaf members.
const SEEDS_OF_LAPSES: Range<u64> = 5000..5200;
const SEEDS_OF_DEAFNESS: Range<u64> = 6000..6200;
/// The seeds of the plan of older members fallen silent, of five.
const SEEDS_OF_SILENCE: Range<u64> = 7000..7100;

/// Runs `seeds` of `plan`, and fails naming every seed that failed.
pub(crate) fn sweep(plan: &Plan, seeds: Range<u64>) -> Vec<Report> {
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

/// Verifies: [DESIGN] RULES.md D1680, D1681, D1682 [VRR §8.1]. Groups of
/// three, one or two of whose members speak none of the links'
/// capabilities, as members of a build without them, stay safe through the
/// faults of `three` and converge. Their view changes go on, the members
/// with asked view changes counting the others willing, and no frame that
/// needs a capability is ever sent a member whose link lacks it.
#[test]
fn groups_of_mixed_builds_stay_safe_and_change_views() {
    for plain in [1, 2] {
        let reports = sweep(&plans::mixed(plain), SEEDS_OF_MIXED);
        let strays: u64 = reports.iter().map(|r| r.strays).sum();
        assert_eq!(strays, 0, "frames sent a member that does not speak them, {plain} plain");
        let changed = reports.iter().filter(|r| r.view > 0).count();
        assert!(changed > 50, "views hardly changed with {plain} plain: {changed}");
    }
}

/// Verifies: [DESIGN] RULES.md D1620, D1682 [VRR §8.1]. Groups of three,
/// one member of which speaks none of the capabilities, whose members
/// crash, the primary among them, stay safe and move on. A primary that
/// lapses is replaced, the others counting the plain member willing, and
/// no frame that needs a capability is sent it.
#[test]
fn mixed_groups_replace_a_lapsed_primary_and_stay_safe() {
    let reports = sweep(&plans::lapsing(1), SEEDS_OF_LAPSES);
    assert_eq!(reports.iter().map(|r| r.strays).sum::<u64>(), 0, "frames sent a member that does not speak them");
    let replaced = reports.iter().filter(|r| r.crashes > 0 && r.view > 0).count();
    assert!(replaced > 150, "lapsed primaries hardly replaced: {replaced}");
    assert!(reports.iter().all(|r| r.committed > 0), "every group commits");
}

/// Verifies: [DESIGN] RULES.md D1620, D1682, D4182 [VRR §8.1]. Groups of
/// three of one build, one backup at a time deaf for up to six view
/// timeouts, never the primary, which would fall silent and be replaced, keep
/// their first view. A deaf backup times out and asks, and the others,
/// hearing their primary, are never willing, so a lone member's timer never
/// deposes a healthy primary. Groups with a plain member, counted willing,
/// stay safe and converge through the same deafness, though they lose that
/// protection.
#[test]
fn a_group_of_one_build_refuses_a_lone_deaf_members_change() {
    let reports = sweep(&plans::deafening(0), SEEDS_OF_DEAFNESS);
    assert!(reports.iter().filter(|r| r.deafened > 0).count() > 150, "members hardly went deaf");
    let changed: Vec<(u64, u64)> = SEEDS_OF_DEAFNESS.zip(&reports).filter(|(_, r)| r.view != 0).map(|(seed, r)| (seed, r.view)).collect();
    assert!(changed.is_empty(), "the seeds and last views of the groups that changed views: {changed:?}");
    let mixed = sweep(&plans::deafening(1), SEEDS_OF_DEAFNESS);
    assert!(mixed.iter().all(|r| r.committed > 0 && r.strays == 0), "every mixed group commits, sending no strays");
}

/// Verifies: [DESIGN] RULES.md D1682 [VRR §8.1]. Groups of five, one
/// member of which speaks none of the capabilities, whose members crash and
/// stay down for long, that older member among them, and go deaf one at a
/// time, stay safe and converge. A replica counts an older member willing
/// only while it hears it, so a silent one never makes up a deaf replica's
/// quorum, and a group whose primary crashed still changes views and
/// commits.
#[test]
fn groups_with_an_older_member_fallen_silent_stay_safe_and_move_on() {
    let reports = sweep(&plans::silencing(1), SEEDS_OF_SILENCE);
    assert_eq!(reports.iter().map(|r| r.strays).sum::<u64>(), 0, "frames sent a member that does not speak them");
    assert!(reports.iter().filter(|r| r.crashes > 0 && r.deafened > 0).count() > 80, "faults hardly met");
    assert!(reports.iter().filter(|r| r.view > 0).count() > 50, "views hardly changed");
    assert!(reports.iter().all(|r| r.committed > 0), "every group commits");
}

/// Verifies: [DESIGN] RULES.md D1681. A group whose last member speaks none
/// of the capabilities, its consensus told nothing of the links, sends that
/// member asks it cannot take, and the link withholds each. Regression
/// test of the simulator's check, which counts what the links withhold.
#[test]
fn a_consensus_not_told_the_links_sends_strays_the_links_withhold() {
    let make: Make = Arc::new(crate::common::make_vr_untold);
    let reports: Vec<Report> = SEEDS_OF_MIXED.take(40).filter_map(|seed| simulate(seed, &plans::mixed(1), &make).ok()).collect();
    assert!(reports.iter().any(|r| r.strays > 0), "nothing withheld");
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
