//! Unit tests of a replica's asking before a view change (RULES.md D1620,
//! R-TEST-1, R-TEST-8), each decision's conditions shown to matter one by
//! one, on a replica of a group of three.

use super::super::frame::{AskChange, ChangeAnswer, Message};
use super::super::{Status, Vr, VrOptions};
use crate::capabilities::ASKED_CHANGES;
use crate::{Capabilities, Consensus, Member, Output, ReplicaId};

/// Replica `me` of a group of three, new, normal in view 0, its options
/// the defaults: a view timeout of 10 ticks.
fn replica(me: u32) -> Vr {
    let members: Vec<Member> = (1..=3).map(|i| Member { id: ReplicaId(i), address: format!("m{i}:1") }).collect();
    Vr::new(&members, ReplicaId(me), VrOptions::default()).unwrap()
}

/// The messages `out` sends, each with whom to.
fn sent(out: &[Output]) -> Vec<(ReplicaId, Message)> {
    out.iter()
        .filter_map(|o| if let Output::Send { to, frame } = o { Some((*to, Message::decode(frame).unwrap().1)) } else { None })
        .collect()
}

/// `vr`'s answer to an ASKCHANGE for `view` from replica `from`.
fn answered(vr: &mut Vr, view: u64, from: u32) -> ChangeAnswer {
    let mut out = Vec::new();
    vr.on_ask_change(AskChange { view, replica: ReplicaId(from) }, &mut out);
    sent(&out).into_iter().find_map(|(_, m)| if let Message::ChangeAnswer(a) = m { Some(a) } else { None }).unwrap()
}

/// `vr`, its timer out, having asked for the next view.
fn asking(mut vr: Vr) -> Vr {
    vr.timers.heard = vr.options.view_timeout_ticks;
    vr.ask_change(false, &mut Vec::new());
    vr
}

/// An answer to an ASKCHANGE for `view` from replica 1, not willing, in
/// view `current`, normal or not.
fn refusal(view: u64, current: u64, normal: bool) -> ChangeAnswer {
    ChangeAnswer { view, replica: ReplicaId(1), willing: false, current, normal }
}

/// Verifies: [DESIGN] RULES.md D1620. A replica is willing to change to a
/// later view it does not hold to, and its answer tells its view and
/// whether it is normal. MC/DC of willing, a view later and not holding:
/// both is willing, a view not later is not, and holding is not. Of
/// holding, a backup holds while it heard its primary within a view
/// timeout, and not after. A primary holds for a view timeout from
/// entering its view, or while a quorum echoed a beat within one, and
/// with neither it does not. One in a view change holds nothing.
#[test]
fn a_replica_is_willing_only_to_change_to_a_later_view_it_does_not_hold() {
    let mut backup = replica(2);
    assert!(!answered(&mut backup, 1, 3).willing, "a backup hearing its primary holds");
    backup.timers.heard = 10;
    let answer = answered(&mut backup, 1, 3);
    assert!(answer.willing, "a backup not hearing its primary");
    assert_eq!((answer.view, answer.replica, answer.current, answer.normal), (1, ReplicaId(2), 0, true));
    assert!(!answered(&mut backup, 0, 3).willing, "no later view");

    let mut primary = replica(1);
    assert!(!answered(&mut primary, 1, 2).willing, "entered within a view timeout");
    primary.timers.now = 20;
    assert!(answered(&mut primary, 1, 2).willing, "neither entered nor echoed within one");
    primary.lead.beats.insert(ReplicaId(2), 15);
    assert!(!answered(&mut primary, 1, 3).willing, "a quorum echoed a beat within one");

    let mut changing = replica(3);
    changing.status = Status::ViewChange;
    let told = answered(&mut changing, 1, 2);
    assert!(told.willing && !told.normal, "one in a view change holds nothing");
}

/// Verifies: [DESIGN] RULES.md D1620. A replica asks for the next view as
/// its timer first runs out and at each heartbeat after, and not between.
/// MC/DC of asking, first or at a beat. Another's ASKCHANGE counts as
/// willing toward its own asking only if it is willing and the view is
/// the one it asks for. MC/DC: an ASKCHANGE for another view, or one it
/// is not willing to, is not counted, and one for its view, willing, is,
/// which with its own makes a quorum, so the view change starts.
#[test]
fn an_ask_for_the_view_asked_for_counts_as_willing() {
    let mut vr = replica(2);
    vr.timers.heard = 10;
    let mut out = Vec::new();
    vr.ask_change(false, &mut out);
    let asked: Vec<ReplicaId> =
        sent(&out).into_iter().filter(|(_, m)| matches!(m, Message::AskChange(a) if a.view == 1)).map(|(to, _)| to).collect();
    assert_eq!(asked, [ReplicaId(1), ReplicaId(3)], "first");
    vr.timers.heard = 11;
    out.clear();
    vr.ask_change(false, &mut out);
    assert!(sent(&out).is_empty(), "neither first nor at a beat");
    vr.ask_change(true, &mut out);
    assert_eq!(sent(&out).len(), 2, "at a beat");

    vr.on_ask_change(AskChange { view: 2, replica: ReplicaId(3) }, &mut Vec::new());
    assert_eq!(vr.status, Status::Normal, "willing, another view");
    vr.timers.heard = 5;
    vr.on_ask_change(AskChange { view: 1, replica: ReplicaId(3) }, &mut Vec::new());
    vr.timers.heard = 11;
    vr.change_if_willing(&mut Vec::new());
    assert_eq!(vr.status, Status::Normal, "its view, not willing");
    vr.on_ask_change(AskChange { view: 1, replica: ReplicaId(3) }, &mut Vec::new());
    assert_eq!((vr.status, vr.view), (Status::ViewChange, 1), "its view, willing");
}

/// Verifies: [DESIGN] RULES.md D1620. The view change asked for starts
/// once its timer is out, the view asked for is the next, and a quorum is
/// willing, this replica counted. MC/DC: each false alone starts none, and
/// all three start it.
#[test]
fn a_view_change_starts_once_a_quorum_is_willing() {
    let willing = |vr: &mut Vr| vr.on_change_answer(ChangeAnswer { willing: true, ..refusal(1, 0, true) }, &mut Vec::new());
    let mut vr = asking(replica(2));
    vr.change_if_willing(&mut Vec::new());
    assert_eq!(vr.status, Status::Normal, "no quorum willing");
    let mut heard = asking(replica(2));
    heard.timers.heard = 3;
    willing(&mut heard);
    assert_eq!(heard.status, Status::Normal, "its primary heard since");
    let mut moved = asking(replica(2));
    moved.view = 1;
    moved.asking.willing.insert(ReplicaId(1));
    moved.change_if_willing(&mut Vec::new());
    assert_eq!(moved.status, Status::Normal, "the view asked for not the next");
    willing(&mut vr);
    assert_eq!((vr.status, vr.view), (Status::ViewChange, 1), "all three");
}

/// Verifies: [DESIGN] RULES.md D1620 [VRR §5.2]. An answer not willing,
/// normal in a view later than the asker's, or in the view the asker is
/// changing to, has the asker learn that view and ask its primary for the
/// log. MC/DC of learning, normal and behind: an answer not normal teaches
/// nothing. Of behind, a later view or the same view while changing: a
/// later view teaches, the same view while changing teaches, the same view
/// while normal does not, and an earlier view while changing does not. An
/// answer to a view not asked for is ignored.
#[test]
fn an_answer_normal_in_a_later_view_teaches_it() {
    let mut vr = asking(replica(3));
    vr.on_change_answer(refusal(1, 2, false), &mut Vec::new());
    assert_eq!((vr.status, vr.view), (Status::Normal, 0), "not normal");
    vr.on_change_answer(refusal(2, 2, true), &mut Vec::new());
    assert_eq!((vr.status, vr.view), (Status::Normal, 0), "a view not asked for");
    let mut out = Vec::new();
    vr.on_change_answer(refusal(1, 1, true), &mut out);
    assert_eq!((vr.status, vr.view), (Status::Transfer, 1), "a later view");
    assert!(sent(&out).iter().any(|(to, m)| *to == ReplicaId(2) && matches!(m, Message::GetState(g) if g.view == 1)), "{out:?}");

    let mut changing = replica(3);
    changing.view = 1;
    changing.status = Status::ViewChange;
    let mut changing = asking(changing);
    changing.on_change_answer(refusal(2, 1, true), &mut Vec::new());
    assert_eq!((changing.status, changing.view), (Status::Transfer, 1), "the same view, changing");

    let mut normal = replica(3);
    normal.view = 1;
    let mut normal = asking(normal);
    normal.on_change_answer(refusal(2, 1, true), &mut Vec::new());
    assert_eq!((normal.status, normal.view), (Status::Normal, 1), "the same view, normal");

    let mut ahead = replica(3);
    ahead.view = 2;
    ahead.status = Status::ViewChange;
    let mut ahead = asking(ahead);
    ahead.on_change_answer(refusal(3, 1, true), &mut Vec::new());
    assert_eq!((ahead.status, ahead.view), (Status::ViewChange, 2), "an earlier view, changing");
}

/// The members `out` sends an ASKCHANGE to.
fn asked(out: &[Output]) -> Vec<ReplicaId> {
    sent(out).into_iter().filter(|(_, m)| matches!(m, Message::AskChange(_))).map(|(to, _)| to).collect()
}

/// Verifies: [DESIGN] RULES.md D1682. A member whose link does not speak
/// asked view changes is sent no ASKCHANGE and counts as willing while it
/// was heard within a view timeout, so a replica of three whose one other
/// speaker is silent still starts the view change at once, as the member
/// without them would by its timer. One silent for a view timeout, or
/// never heard, counts as nothing, and the view change waits. MC/DC of
/// counting it: with its link speaking them it is asked and not counted,
/// and the view change waits for an answer. A replica with no member to
/// ask counts each willing, heard or not, as it changes views by its own
/// timer. A member told again
/// that it speaks them is asked again, and one told it does not is kept
/// unasked as the replica asks again at the next beat.
#[test]
fn a_member_without_asked_changes_is_never_asked_and_counts_as_willing_while_heard() {
    let built = Capabilities::built();
    let mut speaking = replica(2);
    speaking.spoken(ReplicaId(3), built);
    speaking.timers.heard = speaking.options.view_timeout_ticks;
    let mut out = Vec::new();
    speaking.ask_change(false, &mut out);
    assert_eq!(asked(&out), [ReplicaId(1), ReplicaId(3)], "both speak them");
    assert_eq!(speaking.status, Status::Normal, "no answer yet");

    let mut mixed = replica(2);
    mixed.spoken(ReplicaId(3), built.without(ASKED_CHANGES));
    mixed.timers.heard = mixed.options.view_timeout_ticks;
    mixed.asking.heard_from(ReplicaId(3), mixed.timers.now);
    out.clear();
    mixed.ask_change(false, &mut out);
    assert_eq!(asked(&out), [ReplicaId(1)], "never asked");
    assert_eq!((mixed.status, mixed.view), (Status::ViewChange, 1), "counted willing, as heard");

    let mut silent = replica(2);
    silent.spoken(ReplicaId(3), built.without(ASKED_CHANGES));
    silent.asking.heard_from(ReplicaId(3), silent.timers.now);
    silent.timers.now = silent.timers.now.saturating_add(silent.options.view_timeout_ticks);
    silent.timers.heard = silent.options.view_timeout_ticks;
    out.clear();
    silent.ask_change(false, &mut out);
    assert_eq!(asked(&out), [ReplicaId(1)], "never asked");
    assert_eq!(silent.status, Status::Normal, "silent for a view timeout, so not counted");
    let mut unheard = replica(2);
    unheard.spoken(ReplicaId(3), built.without(ASKED_CHANGES));
    unheard.timers.heard = unheard.options.view_timeout_ticks;
    out.clear();
    unheard.ask_change(false, &mut out);
    assert_eq!(unheard.status, Status::Normal, "never heard, so not counted");

    let mut again = replica(2);
    again.spoken(ReplicaId(3), Capabilities::NONE);
    again.spoken(ReplicaId(3), built);
    again.timers.heard = again.options.view_timeout_ticks;
    out.clear();
    again.ask_change(false, &mut out);
    assert_eq!(asked(&out), [ReplicaId(1), ReplicaId(3)], "told again it speaks them");

    let mut kept = replica(2);
    kept.spoken(ReplicaId(1), Capabilities::NONE);
    kept.spoken(ReplicaId(3), Capabilities::NONE);
    kept.timers.heard = kept.options.view_timeout_ticks.saturating_add(1);
    out.clear();
    kept.ask_change(true, &mut out);
    assert!(asked(&out).is_empty(), "a beat asks none of them");
    assert_eq!(kept.status, Status::ViewChange, "none to ask, so by its own timer, heard or not");
}

/// Verifies: [DESIGN] RULES.md D4184. An ASKCHANGE for a view past the
/// next comes from a member in a later view. A primary normal in an
/// earlier view, holding it, gives its view up to the asker's, starting
/// that view's change, and answers willing. MC/DC of giving way, the
/// asker's view later and this a primary normal: an ask for the next view
/// moves no primary, and a backup holding to its view, asked the same, is
/// not moved.
#[test]
fn a_primary_gives_its_view_up_to_a_member_in_a_later_view() {
    let mut primary = replica(1);
    let next = answered(&mut primary, 1, 2);
    assert_eq!((primary.view, primary.status, next.willing), (0, Status::Normal, false), "an ask for the next view moves it not");
    let mut out = Vec::new();
    primary.on_ask_change(AskChange { view: 3, replica: ReplicaId(2) }, &mut out);
    assert_eq!((primary.view, primary.status), (2, Status::ViewChange), "it changes to the asker's view");
    let starts = sent(&out).into_iter().filter(|(_, m)| matches!(m, Message::StartViewChange(s) if s.view == 2)).count();
    assert_eq!(starts, 2, "its STARTVIEWCHANGE goes to both others");
    let answer = sent(&out).into_iter().find_map(|(_, m)| if let Message::ChangeAnswer(a) = m { Some(a) } else { None }).unwrap();
    assert!(answer.willing, "and it answers willing");
    let mut backup = replica(3);
    assert!(!answered(&mut backup, 3, 2).willing, "a backup hearing its primary holds");
    assert_eq!((backup.view, backup.status), (0, Status::Normal), "and stays in its view");
}
