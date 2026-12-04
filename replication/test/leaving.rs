//! A member leaving its group (RULES.md D57, D3330, [VRR §7]). A replica
//! that learns an epoch which does not name it is told `Removed`, and its
//! database retired, at once, whether a quorum of the new members is
//! normal in the epoch yet or not. It answers the new members still, out
//! of its log, until they are, so an epoch that needs it to begin is
//! begun. A state transfer it fetched before installs after it was
//! retired, and delivers its database nothing (D3332).

use turborel_replication::{Input, Lsn, Output, ReplicaEvent, ReplicaId};
use turborel_test_support::replication::Group;

use crate::common::{committed, epochs, members, record, serving, settle_without};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);

/// A group of three serving, records `a` and `b` committed everywhere.
fn with_two_records() -> Group {
    let mut group = serving(3);
    for name in ["a", "b"] {
        group.step(ONE, Input::Append(record(name)));
        group.settle();
    }
    group.tick();
    group.settle();
    group
}

/// How many times `outputs` told the replica it was removed.
fn told_removed(outputs: &[Output]) -> usize {
    outputs.iter().filter(|o| **o == Output::Event(ReplicaEvent::Removed)).count()
}

/// Ticks the group `times` times, delivering the frames waiting after each
/// tick but those between `a` and `b`, which are lost both ways.
fn run_apart(group: &mut Group, (a, b): (ReplicaId, ReplicaId), times: u32) {
    for _ in 0..times {
        group.tick();
        loop {
            group.drop_frames(|f| (f.from == a && f.to == b) || (f.from == b && f.to == a));
            if !group.deliver() {
                break;
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D3330, D57 [VRR §7]. A member removed from a
/// group of three, the one member kept besides the primary cut off, enters
/// the epoch that does not name it as the mark commits. One new member
/// alone is normal in it, no quorum, so it stays leaving, however long.
/// It learns it is removed from the epoch it entered alone, told
/// `Removed` once, right after the epoch, its database retired before,
/// and given no record after.
///
/// Regression test (R-TEST-7). It was told nothing and its database not
/// retired until a quorum of the new members was normal, so a member
/// removed from a group that had lost its majority served on, as one did
/// in a run of the fault suite.
#[test]
fn a_member_entering_an_epoch_without_it_is_told_removed_at_once() {
    let mut group = with_two_records();
    group.step(ONE, Input::Reconfigure { record: record("r").to_vec(), configuration: members(&[1, 2]) });
    for _ in 0_u32..20_u32 {
        settle_without(&mut group, &[TWO]);
        group.tick();
    }
    settle_without(&mut group, &[TWO]);
    let three = group.node(THREE);
    assert_eq!(epochs(&three.outputs), vec![(1, vec![1, 2])], "{:?}", three.outputs);
    assert!(three.consensus.describe().contains("status: Leaving"), "no quorum normal: {}", three.consensus.describe());
    assert_eq!(told_removed(&three.outputs), 1, "{:?}", three.outputs);
    let entered = three.outputs.iter().position(|o| matches!(o, Output::Event(ReplicaEvent::Reconfigured { epoch: 1, .. }))).unwrap();
    let retired = three.outputs.iter().position(|o| *o == Output::Retire).unwrap();
    let told = three.outputs.iter().position(|o| *o == Output::Event(ReplicaEvent::Removed)).unwrap();
    assert!(entered < retired && retired < told, "retired, then told, as it enters: {:?}", three.outputs);
    let after = &three.outputs[retired..];
    assert!(!after.iter().any(|o| matches!(o, Output::Deliver { .. })), "nothing delivered once retired: {after:?}");
}

/// Verifies: [DESIGN] RULES.md D3330, D57 [VRR §7]. The primary of a group
/// of three is removed, the two others kept. The mark reaches the second
/// member alone, the third cut off, and commits there, so the primary
/// enters the new epoch leaving, told `Removed` and its database retired
/// at once. Then the two new members are cut from each other, so either
/// learns the epoch from the member leaving alone, which answers them out
/// of its log though it is retired. Both enter the epoch, normal in it,
/// and the member leaving is removed, told nothing more. Once they hear
/// each other again, a record the epoch's primary commits reaches the
/// backup, and neither lost one committed before.
#[test]
fn a_member_leaving_brings_the_new_members_into_the_epoch() {
    let mut group = with_two_records();
    group.step(ONE, Input::Reconfigure { record: record("r").to_vec(), configuration: members(&[2, 3]) });
    settle_without(&mut group, &[THREE]);
    let leaving = group.node(ONE);
    assert_eq!(epochs(&leaving.outputs), vec![(1, vec![2, 3])], "{:?}", leaving.outputs);
    assert!(leaving.outputs.contains(&Output::Retire) && told_removed(&leaving.outputs) == 1, "{:?}", leaving.outputs);
    run_apart(&mut group, (TWO, THREE), 40);
    for id in [TWO, THREE] {
        let node = group.node(id);
        assert_eq!(epochs(&node.outputs), vec![(1, vec![2, 3])], "{id:?} learns the epoch from the member leaving: {:?}", node.outputs);
    }
    let removed = group.node(ONE);
    assert!(removed.consensus.describe().contains("status: Removed"), "{}", removed.consensus.describe());
    assert_eq!(told_removed(&removed.outputs), 1, "told once: {:?}", removed.outputs);
    for _ in 0_u32..30_u32 {
        group.tick();
        group.settle();
    }
    let primary = [TWO, THREE].into_iter().find(|&id| group.node(id).consensus.describe().contains("serving true"));
    let primary =
        primary.unwrap_or_else(|| panic!("{} | {}", group.node(TWO).consensus.describe(), group.node(THREE).consensus.describe()));
    group.step(primary, Input::Append(record("c")));
    // The backup learns the commit at the primary's next heartbeats.
    for _ in 0_u32..4_u32 {
        group.settle();
        group.tick();
    }
    group.settle();
    // The primary's database wrote the record itself, so only the backup's
    // is given it.
    let all: Vec<turborel_replication::Record> = ["a", "b", "r", "c"].into_iter().map(record).collect();
    let backup = if primary == TWO { THREE } else { TWO };
    assert!(committed(&group.node(primary).outputs).contains(&4), "{:?}", group.node(primary).outputs);
    assert_eq!(group.node(primary).applied, all[..3], "{:?}", group.node(primary).outputs);
    assert_eq!(group.node(backup).applied, all, "{:?}", group.node(backup).outputs);
}

/// Verifies: [DESIGN] RULES.md D3332, D3330, D57. A backup lets its
/// journal go through the records it holds, then crashes, its database
/// empty again, so as it opens it fetches a state transfer from the
/// primary. Before it is installed, the group is reconfigured without it,
/// and it learns the epoch from the primary's answer to its next GETSTATE,
/// leaving, its database retired. The transfer is installed after all, as
/// the driver had taken it before the retirement. The records it then
/// holds are committed and durable, yet none is delivered to the database
/// retired, which would refuse them and stop the node.
#[test]
fn a_state_transfer_installed_once_leaving_delivers_nothing() {
    let mut group = with_two_records();
    let retained = group.step(THREE, Input::Retain(Lsn(2)));
    assert!(retained.contains(&Output::Retain { through: Lsn(2) }), "{retained:?}");
    group.crash(THREE, 0);
    let opened = group.step(THREE, Input::Opened(Lsn(0)));
    assert!(opened.contains(&Output::FetchState { from: ONE }), "its database behind the window: {opened:?}");
    group.step(ONE, Input::Reconfigure { record: record("r").to_vec(), configuration: members(&[1, 2]) });
    for _ in 0_u32..20_u32 {
        settle_without(&mut group, &[THREE]);
        if !epochs(&group.node(TWO).outputs).is_empty() {
            break;
        }
        group.tick();
    }
    let two = group.node(TWO);
    assert_eq!(epochs(&two.outputs), vec![(1, vec![1, 2])], "{} | {}", group.node(ONE).consensus.describe(), two.consensus.describe());
    // Heard again, it asks the primary for the state at its next heartbeat,
    // and is answered with the log of the epoch without it.
    for _ in 0_u32..10_u32 {
        group.tick();
        group.settle();
        if group.node(THREE).consensus.describe().contains("status: Leaving") {
            break;
        }
    }
    let leaving = group.node(THREE);
    assert!(leaving.consensus.describe().contains("status: Leaving"), "{}", leaving.consensus.describe());
    assert!(leaving.outputs.contains(&Output::Retire) && told_removed(&leaving.outputs) == 1, "{:?}", leaving.outputs);
    let installed = group.step(THREE, Input::Installed { holds: Lsn(2), records: Vec::new() });
    assert!(installed.iter().any(|o| matches!(o, Output::PersistState(_))), "the transfer is installed: {installed:?}");
    assert!(!installed.iter().any(|o| matches!(o, Output::Deliver { .. })), "nothing delivered once retired: {installed:?}");
    assert!(group.node(THREE).applied.is_empty(), "{:?}", group.node(THREE).applied);
}
