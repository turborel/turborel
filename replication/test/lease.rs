//! A primary's reads confirmed by a lease (RULES.md D1417). Its backups
//! echo the beat of each heartbeat. Its reads stay confirmed for the lease
//! from the beat a quorum echoed. A backup that still hears its primary
//! takes no part in a view change another starts.

use turborel_replication::{Input, Output, ReplicaId};
use turborel_test_support::replication::Group;

use crate::common::{options, served, serving, vr_group};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);

/// The ticks of the last lease replica `id` told among its outputs from
/// the `from`th on, if it told one.
fn told(group: &Group, id: ReplicaId, from: usize) -> Option<u64> {
    group.node(id).outputs[from..].iter().rev().find_map(|o| if let Output::Lease { ticks } = o { Some(*ticks) } else { None })
}

/// A run of the group's three replicas, a tick at a time, frames between
/// them delivered but those a tick's `lost` names. It keeps the tick at
/// which replica ONE's reads lapse, counted from the run's start.
struct Run {
    group: Group,
    now: u64,
    lapses: u64,
}

impl Run {
    /// One tick of every replica, its frames then delivered as `lost`
    /// lets them.
    fn tick(&mut self, lost: &dyn Fn(ReplicaId, ReplicaId) -> bool) {
        self.now += 1;
        let from = self.group.node(ONE).outputs.len();
        for id in [ONE, TWO, THREE] {
            self.group.step(id, Input::Tick);
        }
        loop {
            self.group.drop_frames(|f| lost(f.from, f.to));
            if !self.group.deliver() {
                break;
            }
        }
        if let Some(ticks) = told(&self.group, ONE, from) {
            self.lapses = self.now.saturating_add(ticks);
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1417. A primary's reads, confirmed while
/// its backups echo its beats, lapse within a lease of the last beat they
/// echoed. They lapse before the backups' view change has a primary
/// serving. Regression test (R-TEST-7). A primary cut off from both its
/// backups, its packets dropped both ways, kept serving reads of a state
/// the backups' new view went on to change.
#[test]
fn an_isolated_primary_stops_confirming_reads_before_a_later_view_serves() {
    let mut run = Run { group: serving(3), now: 0, lapses: 0 };
    for _ in 0..10_u32 {
        run.tick(&|_, _| false);
    }
    assert!(run.lapses > run.now, "a primary its backups hear has its reads confirmed: {} at {}", run.lapses, run.now);
    let cut = run.now;
    let isolated = |from: ReplicaId, to: ReplicaId| from == ONE || to == ONE;
    while served(&run.group.node(TWO).outputs).is_empty() {
        run.tick(&isolated);
        assert!(run.now < cut + 100, "the backups never served a later view");
    }
    let options = options();
    assert!(run.lapses <= run.now, "the reads lapse at {} before view 1 serves at {}", run.lapses, run.now);
    assert!(run.lapses <= cut + options.lease_ticks + options.heartbeat_ticks, "within a lease of the last beat echoed");
}

/// Verifies: [DESIGN] RULES.md D1417. A backup that still hears its
/// primary takes no part in the view change a backup cut off from the
/// primary starts. So the primary, which a quorum still follows, keeps its
/// view and its reads confirmed. Once the primary is cut off from it too,
/// it joins the view change, at its own timeout.
#[test]
fn a_backup_hearing_its_primary_takes_no_part_in_a_view_change() {
    let mut run = Run { group: serving(3), now: 0, lapses: 0 };
    let between = |a: ReplicaId, b: ReplicaId| move |from: ReplicaId, to: ReplicaId| (from == a && to == b) || (from == b && to == a);
    let apart = between(ONE, TWO);
    for _ in 0..30_u32 {
        run.tick(&apart);
    }
    let three = run.group.node(THREE).consensus.describe();
    assert!(three.contains("view: 0, status: Normal"), "THREE stays normal in view 0: {three}");
    assert!(served(&run.group.node(TWO).outputs).is_empty() && served(&run.group.node(THREE).outputs).is_empty());
    assert!(run.lapses > run.now, "the primary's reads stay confirmed by THREE's echoes");
    let cut = |from: ReplicaId, to: ReplicaId| from == ONE || to == ONE;
    for _ in 0..30_u32 {
        run.tick(&cut);
    }
    assert!(!served(&run.group.node(TWO).outputs).is_empty() || !served(&run.group.node(THREE).outputs).is_empty(), "a later view serves");
}

/// Verifies: [DESIGN] RULES.md D1417. The primary of a group of one, which
/// no other view can supersede, has its reads confirmed for ever. A
/// backup tells no lease.
#[test]
fn a_group_of_one_confirms_reads_for_ever() {
    let mut group = vr_group(1);
    group.tick();
    group.settle();
    assert_eq!(told(&group, ONE, 0), Some(u64::MAX));
    let mut three = serving(3);
    three.tick();
    three.settle();
    assert_eq!(told(&three, TWO, 0), None);
}
