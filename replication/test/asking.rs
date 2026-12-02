//! A replica asks the others before it changes views (RULES.md D1620). One
//! that alone does not hear its primary deposes no primary the rest
//! follow, and one in an old view learns the group's view from any other
//! member's answer.

use turborel_replication::{Input, Lsn, Output, ReplicaEvent, ReplicaId, Role};
use turborel_test_support::replication::Group;

use crate::common::{record, run, served, serving};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);

/// Ticks enough for a view timeout and the asking after it.
const TIMEOUT: u32 = 12;

/// The tag of STARTVIEWCHANGE frames.
const START_VIEW_CHANGE: u8 = 4;
/// The tag of GETSTATE frames.
const GET_STATE: u8 = 7;
/// The tag of ASKCHANGE frames.
const ASK_CHANGE: u8 = 13;

/// Whether `outputs` send a frame of `tag`, to `to` if given.
fn sent(outputs: &[Output], tag: u8, to: Option<ReplicaId>) -> bool {
    outputs
        .iter()
        .any(|o| matches!(o, Output::Send { to: sent_to, frame } if frame.first() == Some(&tag) && to.is_none_or(|t| t == *sent_to)))
}

/// Ticks every replica `times` times, delivering frames between ticks but
/// those for which `lost` holds.
fn ticks(group: &mut Group, times: u32, lost: impl Fn(ReplicaId, ReplicaId) -> bool) {
    for _ in 0..times {
        group.tick();
        loop {
            group.drop_frames(|f| lost(f.from, f.to));
            if !group.deliver() {
                break;
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1620 [VRR §4.2]. A backup that hears
/// nothing, though the others hear it, as one whose incoming links went
/// silent, asks the others to change views at its timer, again and again.
/// The others hear their primary, so none is willing, and it never starts
/// a view change. The primary serves on in view 0. Its links back, the
/// backup takes the next record in the view it never left.
#[test]
fn a_backup_alone_not_hearing_its_primary_deposes_none() {
    let mut group = serving(3);
    group.step(ONE, Input::Append(record("a")));
    group.settle();
    let from = group.node(ONE).outputs.len();
    ticks(&mut group, 3 * TIMEOUT, |_, to| to == THREE);
    let three = &group.node(THREE).outputs;
    assert!(!group.node(ONE).outputs[from..].contains(&Output::Role(Role::Backup)), "the primary serves on");
    assert!(!sent(three, START_VIEW_CHANGE, None), "it started no view change");
    assert!(sent(three, ASK_CHANGE, Some(ONE)) && sent(three, ASK_CHANGE, Some(TWO)), "it asked");
    assert!(served(&group.node(TWO).outputs).is_empty() && served(&group.node(THREE).outputs).is_empty());
    group.step(ONE, Input::Append(record("b")));
    group.settle();
    assert_eq!(group.node(THREE).journal.records(), &[record("a"), record("b")]);
}

/// Verifies: [DESIGN] RULES.md D1620 [VRR §5.2]. A member in view 0 while
/// the others moved to view 1, whose primary's frames to it are lost, asks
/// to change views at its timer. The backup of view 1 is not willing, and
/// its answer tells view 1, normal. So the member learns view 1 and asks
/// view 1's primary for its log (GETSTATE), never starting a view change.
/// Its link to the primary back, it is normal in view 1, whose primary was
/// never deposed.
#[test]
fn a_member_in_an_old_view_learns_the_view_from_another_member() {
    let mut group = serving(3);
    group.step(ONE, Input::Append(record("a")));
    group.settle();
    // The primary, made again from its journal, gives its view up, and
    // the second member serves view 1, the third hearing none of it.
    group.crash(ONE, usize::MAX);
    group.step(ONE, Input::Opened(Lsn(0)));
    run(&mut group, &[ONE, TWO], TIMEOUT, &[THREE]);
    assert_eq!(served(&group.node(TWO).outputs), [1]);
    let before = group.node(THREE).outputs.len();
    ticks(&mut group, TIMEOUT, |sender, to| sender == TWO && to == THREE);
    let three = &group.node(THREE).outputs[before..];
    assert!(!sent(three, START_VIEW_CHANGE, None), "it started no view change");
    assert!(sent(three, GET_STATE, Some(TWO)), "it learned view 1, and asked its primary for the log: {three:?}");
    assert!(sent(three, ASK_CHANGE, None), "it asked");
    ticks(&mut group, 4, |_, _| false);
    assert!(group.node(THREE).outputs.contains(&Output::Event(ReplicaEvent::ViewChanged { view: 1, primary: TWO })));
    assert_eq!(served(&group.node(TWO).outputs), [1], "view 1's primary never deposed");
    assert_eq!(group.node(THREE).journal.records(), &[record("a")]);
}
