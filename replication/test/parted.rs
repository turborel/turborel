//! Groups whose links are cut in part (RULES.md D4182, D4183). A primary
//! no quorum answers falls silent, so a backup that still hears it joins
//! the view change of a member that reaches a quorum, and a view forms
//! within a few view timeouts. A primary a quorum answers is never
//! deposed, and one member cut off alone moves nothing. A member left in a
//! later view, its change never formed, rejoins the group (RULES.md D4184).

use turborel_replication::{Input, Output, ReplicaEvent, ReplicaId, Role};
use turborel_test_support::replication::Group;

use crate::common::{committed, record, run_parted, served, serving};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);
const FOUR: ReplicaId = ReplicaId(4);

/// The ticks of a view timeout in the tests' options.
const VIEW_TIMEOUT: u32 = 10;

/// The view timeouts within which a view must form and commit.
const BOUND: u32 = 8;

/// The links cut in a group of four whose primary, the first, reaches only
/// the fourth, while the third reaches the second and the fourth. Kept are
/// the links 1 and 4, 2 and 3, and 3 and 4.
const FOUR_PARTED: [(u32, u32); 3] = [(1, 2), (1, 3), (2, 4)];

/// The links cut in a ring of five, each member reaching the two beside it.
const RING: [(u32, u32); 5] = [(1, 3), (1, 4), (2, 4), (2, 5), (3, 5)];

/// The ticks it takes, at most `most`, until a member of `among` serves a
/// view, its links `cut`, and that member.
fn until_served(group: &mut Group, among: &[ReplicaId], cut: &[(u32, u32)], most: u32) -> Option<(u32, ReplicaId)> {
    let from: Vec<usize> = among.iter().map(|&id| group.node(id).outputs.len()).collect();
    for tick in 1..=most {
        run_parted(group, 1, cut);
        let serving = among.iter().zip(&from).find(|&(&id, &at)| !served(&group.node(id).outputs[at..]).is_empty());
        if let Some((&id, _)) = serving {
            return Some((tick, id));
        }
    }
    None
}

/// Whether any of `ids` changed views since the first `from` outputs of
/// each.
fn changed(group: &Group, ids: &[ReplicaId], from: &[usize]) -> bool {
    ids.iter()
        .zip(from)
        .any(|(&id, &at)| group.node(id).outputs[at..].iter().any(|o| matches!(o, Output::Event(ReplicaEvent::ViewChanged { .. }))))
}

/// Verifies: [DESIGN] RULES.md D4182, D4183 [VRR §4.2]. The partition of a
/// group of four in which the primary reaches only the fourth member,
/// while the third reaches the second and the fourth. The primary's lease
/// lapses, and after two view timeouts with no quorum's echo it falls silent,
/// sending no PREPARE of a record it takes. The fourth then stops hearing it and is willing,
/// so the third, which reaches a quorum, has a view formed within `BOUND`
/// view timeouts, the second member sending its DOVIEWCHANGE on the one
/// STARTVIEWCHANGE it hears, f of a group of four. A record appended there
/// commits. Healed, the old primary follows the new view and holds every
/// record committed, each once, the record it kept unsent gone. Regression test (R-TEST-7). A backup that
/// still heard the primary kept the view change from ever forming.
#[test]
fn a_member_reaching_a_quorum_replaces_a_primary_that_reaches_none() {
    let mut group = serving(4);
    group.step(ONE, Input::Append(record("a")));
    group.settle();
    let (formed, primary) = until_served(&mut group, &[TWO, THREE, FOUR], &FOUR_PARTED, BOUND * VIEW_TIMEOUT).expect("a view forms");
    assert_eq!(primary, THREE, "the member reaching a quorum serves, after {formed} ticks");
    let kept = group.step(ONE, Input::Append(record("x")));
    assert!(!kept.iter().any(|o| matches!(o, Output::Send { .. })), "the silent primary sends no PREPARE");
    let before = group.node(THREE).outputs.len();
    group.step(THREE, Input::Append(record("b")));
    run_parted(&mut group, 2, &FOUR_PARTED);
    assert_eq!(committed(&group.node(THREE).outputs[before..]), [2], "the record commits in the new view");
    run_parted(&mut group, 4 * VIEW_TIMEOUT, &[]);
    assert_eq!(group.node(ONE).journal.records(), &[record("a"), record("b")], "healed, the old primary holds the log");
    let one = &group.node(ONE).outputs;
    assert!(one.iter().any(|o| matches!(o, Output::Role(Role::Backup))), "it follows as a backup");
}

/// Verifies: [DESIGN] RULES.md D4182 [VRR §4.2]. A ring of five, each
/// member reaching the two beside it. The primary reaches a quorum, so it
/// keeps its lease and its view, and a record appended commits within
/// `BOUND` view timeouts. The members it does not reach ask, and none of
/// those hearing it is willing, so no view changes.
#[test]
fn a_ring_of_five_commits_in_its_view() {
    let mut group = serving(5);
    let ids: Vec<ReplicaId> = (1..=5).map(ReplicaId).collect();
    let from: Vec<usize> = ids.iter().map(|&id| group.node(id).outputs.len()).collect();
    run_parted(&mut group, 3 * VIEW_TIMEOUT, &RING);
    group.step(ONE, Input::Append(record("a")));
    run_parted(&mut group, BOUND * VIEW_TIMEOUT, &RING);
    assert_eq!(committed(&group.node(ONE).outputs[from[0]..]), [1], "the record commits");
    assert!(!changed(&group, &ids, &from), "no view changes");
}

/// Verifies: [DESIGN] RULES.md D4182, D1620. One member of four cut off
/// alone for many view timeouts moves nothing. It asks, and the others,
/// hearing a primary a quorum answers, are never willing, and the primary
/// never falls silent. Records commit meanwhile, and joined again the
/// member holds them in the view it never left.
#[test]
fn a_member_cut_off_alone_moves_nothing() {
    let mut group = serving(4);
    let ids = [ONE, TWO, THREE, FOUR];
    let from: Vec<usize> = ids.iter().map(|&id| group.node(id).outputs.len()).collect();
    let alone = [(3, 1), (3, 2), (3, 4)];
    run_parted(&mut group, BOUND * VIEW_TIMEOUT, &alone);
    group.step(ONE, Input::Append(record("a")));
    run_parted(&mut group, BOUND * VIEW_TIMEOUT, &alone);
    assert_eq!(committed(&group.node(ONE).outputs[from[0]..]), [1], "the record commits without the member");
    run_parted(&mut group, 2 * VIEW_TIMEOUT, &[]);
    assert!(!changed(&group, &ids, &from), "no view changes");
    assert_eq!(group.node(THREE).journal.records(), &[record("a")]);
}

/// Verifies: [DESIGN] RULES.md D4182, D1417. A primary of three that lost
/// its link to one backup but is answered by the other keeps its view
/// through many view timeouts. The backup cut from it asks, the other
/// hears the primary and refuses, and the primary, a quorum echoing it,
/// never falls silent and commits on.
#[test]
fn a_primary_a_quorum_answers_is_not_deposed() {
    let mut group = serving(3);
    let ids = [ONE, TWO, THREE];
    let from: Vec<usize> = ids.iter().map(|&id| group.node(id).outputs.len()).collect();
    run_parted(&mut group, BOUND * VIEW_TIMEOUT, &[(1, 2)]);
    let taken = group.step(ONE, Input::Append(record("a")));
    assert!(!taken.contains(&Output::Event(ReplicaEvent::AppendRefused)), "the primary takes the record");
    run_parted(&mut group, BOUND * VIEW_TIMEOUT, &[(1, 2)]);
    assert_eq!(committed(&group.node(ONE).outputs[from[0]..]), [1]);
    assert!(!changed(&group, &ids, &from), "no view changes");
}

/// Ticks every replica `times` times, delivering frames between ticks but
/// those `lost` holds of, by sender and receiver.
fn run_losing(group: &mut Group, times: u32, lost: impl Fn(u32, u32) -> bool) {
    for _ in 0..times {
        group.tick();
        loop {
            group.drop_frames(|f| lost(f.from.0, f.to.0));
            if !group.deliver() {
                break;
            }
        }
    }
}

/// Verifies: [DESIGN] RULES.md D4184, D1620 [VRR §4.2]. A group of three
/// whose primary is cut from both backups, and the second's frames to the
/// third lost. Both time out and ask, the third's ask makes the second
/// willing, and the second starts the change to view 1, whose
/// STARTVIEWCHANGE reaches no one. The primary's link to the third is made
/// again, so the third holds to view 0, and the second, its change timed
/// out, asks for view 2. Healed, the primary, normal in view 0, gives its
/// view up to the asker's, so the second rejoins the group and holds a
/// record committed after. Regression test (R-TEST-7). The second asked
/// forever, the primary unwilling and in a view earlier than its own.
#[test]
fn a_member_left_in_a_later_view_rejoins_the_group() {
    let mut group = serving(3);
    let primary_cut = |from: u32, to: u32| from.min(to) == 1;
    run_losing(&mut group, VIEW_TIMEOUT + 1, |from, to| primary_cut(from, to) || (from, to) == (2, 3));
    run_losing(&mut group, 2 * VIEW_TIMEOUT, |from, to| (from.min(to), from.max(to)) == (1, 2) || (from, to) == (2, 3));
    run_losing(&mut group, BOUND * VIEW_TIMEOUT, |_, _| false);
    let leading = [ONE, TWO, THREE].into_iter().find(|&id| {
        let outputs = &group.node(id).outputs;
        let last_role = outputs.iter().rev().find_map(|o| if let Output::Role(role) = o { Some(*role) } else { None });
        matches!(last_role, Some(Role::Primary { .. }))
    });
    let primary = leading.expect("a member serves");
    group.step(primary, Input::Append(record("b")));
    run_losing(&mut group, 2 * VIEW_TIMEOUT, |_, _| false);
    for id in [ONE, TWO, THREE] {
        assert_eq!(group.node(id).journal.records(), &[record("b")], "replica {} holds the record", id.0);
    }
}
