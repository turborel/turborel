//! Unit tests of a primary falling silent (RULES.md D4182, R-TEST-1,
//! R-TEST-8), each condition shown to matter one by one.

use super::super::frame::{Message, Recovery};
use super::super::{Vr, VrOptions};
use crate::{Consensus, Input, Lsn, Member, Output, Record, ReplicaEvent, ReplicaId};

/// Replica 1, the primary of view 0 of a new group of `count`, serving,
/// its options the defaults: a view timeout of 10 ticks.
fn primary(count: u32) -> Vr {
    let members: Vec<Member> = (1..=count).map(|i| Member { id: ReplicaId(i), address: format!("m{i}:1") }).collect();
    let mut vr = Vr::new(&members, ReplicaId(1), VrOptions::default()).unwrap();
    vr.step(Input::Opened(Lsn(0)), &mut Vec::new());
    vr
}

/// The COMMITs sent over `ticks` ticks, each in time if `counted`.
fn heartbeats(vr: &mut Vr, ticks: u64, counted: bool) -> usize {
    let mut out = Vec::new();
    for _ in 0..ticks {
        vr.tick(counted, &mut out);
    }
    out.iter()
        .filter(|o| matches!(o, Output::Send { frame, .. } if matches!(Message::decode(frame).unwrap().1, Message::Commit(_))))
        .count()
}

/// Whether `vr` takes a record appended now, and whether it sends a
/// PREPARE of it.
fn appended(vr: &mut Vr) -> (bool, bool) {
    let mut out = Vec::new();
    vr.append(Record::from(&b"r"[..]), &mut out);
    let prepared =
        out.iter().any(|o| matches!(o, Output::Send { frame, .. } if matches!(Message::decode(frame).unwrap().1, Message::Prepare(_))));
    (!out.contains(&Output::Event(ReplicaEvent::AppendRefused)), prepared)
}

/// Verifies: [DESIGN] RULES.md D4182. A primary of three that no backup
/// answers beats on through two view timeouts less a tick, preparing
/// records, and falls silent at the second, sending no COMMIT and no PREPARE
/// though it still takes records. MC/DC of beating, a beat due and not
/// lapsed: lapsed alone stops it. Of preparing, lapsed alone stops it.
#[test]
fn a_primary_no_quorum_answers_falls_silent_at_two_view_timeouts() {
    let mut vr = primary(3);
    let timeout = 2 * vr.options.view_timeout_ticks;
    assert!(heartbeats(&mut vr, timeout - 1, true) > 0, "it beats before the timeout");
    assert!(!vr.lapsed(), "not lapsed before the timeout");
    assert_eq!(appended(&mut vr), (true, true), "it takes and prepares a record before the timeout");
    assert_eq!(heartbeats(&mut vr, 1, true), 0, "no COMMIT at the timeout");
    assert!(vr.lapsed(), "lapsed at two view timeouts");
    assert_eq!(heartbeats(&mut vr, 3 * timeout, true), 0, "silent after it");
    assert_eq!(appended(&mut vr), (true, false), "it takes a record and prepares none");
}

/// Verifies: [DESIGN] RULES.md D4182, D1624. Ticks taken late, as after a
/// stall, count no silence of the quorum, so a primary that took many
/// beats on. And a quorum's echo moving starts the count again, so a
/// primary answered never falls silent, and one fallen silent beats again
/// once an echo of a beat it sent comes. MC/DC of the count, the echo
/// moved or not: moved resets it, unmoved adds a tick in time.
#[test]
fn late_ticks_and_a_quorums_echo_keep_a_primary_beating() {
    let mut vr = primary(3);
    let timeout = 2 * vr.options.view_timeout_ticks;
    assert!(heartbeats(&mut vr, 3 * timeout, false) > 0, "late ticks count nothing");
    assert!(!vr.lapsed());
    for round in 0_u32..3 {
        vr.echoed(ReplicaId(2), vr.timers.now);
        assert!(heartbeats(&mut vr, timeout - 1, true) > 0, "answered in round {round}, it beats");
        assert!(!vr.lapsed(), "round {round}");
    }
    heartbeats(&mut vr, 2, true);
    assert!(vr.lapsed(), "no echo for two view timeouts");
    vr.echoed(ReplicaId(2), vr.timers.now);
    assert!(heartbeats(&mut vr, 2, true) > 0, "an echo moved, it beats again");
}

/// A RECOVERY of `member` taken by `vr`.
fn recovering(vr: &mut Vr, member: u32) {
    let frame = Message::Recovery(Recovery { replica: ReplicaId(member), nonce: 7 }).encode(0);
    vr.step(Input::Received { from: ReplicaId(member), frame }, &mut Vec::new());
}

/// Verifies: [DESIGN] RULES.md D4280. A primary of two fallen silent, its
/// one backup not yet started, beats again once it answers that backup's
/// RECOVERY. One about to fall silent as it answers starts its count
/// again, so the member just recovered is sent beats to echo. A primary of
/// four fallen silent stays silent when one member recovers from it, as
/// often as it asks, and beats once a second does, as a quorum is three.
/// MC/DC of starting the count again, the members answered making a quorum
/// or not.
#[test]
fn a_silent_primary_beats_again_once_a_quorum_recovered_from_it() {
    let mut two = primary(2);
    let timeout = 2 * two.options.view_timeout_ticks;
    heartbeats(&mut two, timeout, true);
    assert!(two.lapsed(), "no backup answered");
    recovering(&mut two, 2);
    assert!(!two.lapsed(), "a quorum with itself recovered from it");
    assert!(heartbeats(&mut two, 2, true) > 0, "it beats again");
    let mut late = primary(2);
    heartbeats(&mut late, timeout - 1, true);
    recovering(&mut late, 2);
    assert!(heartbeats(&mut late, timeout - 1, true) > 0, "the count started again as it answered");
    assert!(!late.lapsed());
    let mut four = primary(4);
    heartbeats(&mut four, timeout, true);
    assert!(four.lapsed());
    recovering(&mut four, 3);
    recovering(&mut four, 3);
    assert!(four.lapsed(), "itself and one member are no quorum of four");
    assert_eq!(heartbeats(&mut four, 4, true), 0, "still silent");
    recovering(&mut four, 4);
    assert!(!four.lapsed(), "itself and two members are a quorum of four");
    assert!(heartbeats(&mut four, 2, true) > 0, "it beats again");
}

/// Verifies: [DESIGN] RULES.md D4182. A group of one, whose quorum is
/// itself, never falls silent.
#[test]
fn a_group_of_one_never_falls_silent() {
    let mut vr = primary(1);
    let ticks = 5 * vr.options.view_timeout_ticks;
    heartbeats(&mut vr, ticks, true);
    assert!(!vr.lapsed());
    assert_eq!(appended(&mut vr), (true, false), "a group of one has none to prepare");
}
