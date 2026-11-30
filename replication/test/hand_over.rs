//! A primary's view handed to a member by one view change (RULES.md
//! D1490), as ALTER DATABASE REPLICATION PRIMARY TO asks. The primary
//! appends nothing more until the member holds every record, then gives
//! its view up for the member's, deposed before any frame of it. A member
//! not caught up is refused, as are a member of no group, the primary
//! itself and a backup asked. Through partitions and crashes the group
//! stays safe, and its history serializable.

use std::ops::Range;
use std::sync::Arc;

use turborel_replication::{HandOver, Input, Output, ReplicaId, Role};
use turborel_test_support::replication::sim::{AppendsReport, Report, plans, simulate, simulate_appends};
use turborel_test_support::replication::{Group, Make};

use crate::common::{committed, make_vr, options, record, run, served, serving};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);
const ALL: [ReplicaId; 3] = [ONE, TWO, THREE];

/// The answer of a hand-over among `outputs`, if one is.
fn answer(outputs: &[Output]) -> Option<HandOver> {
    outputs.iter().find_map(|o| if let Output::HandOver(a) = o { Some(*a) } else { None })
}

/// Whether `outputs` assign a record a position.
fn assigned(outputs: &[Output]) -> bool {
    outputs.iter().any(|o| matches!(o, Output::Assigned(_)))
}

/// A group of three whose first serves view 0, its backups having echoed
/// its beats, and holding record `a` committed.
fn caught_up() -> Group {
    let mut group = serving(3);
    assert!(assigned(&group.step(ONE, Input::Append(record("a")))));
    group.settle();
    run(&mut group, &ALL, 4, &[]);
    group
}

/// Verifies: [EXTENSION] RULES.md D1490 [VRR §4.2]. A primary asked to hand
/// its view to a member caught up begins at once. It stops confirming
/// reads and is deposed before any frame of the view change to view 2,
/// the member's next view as views go round. The member then serves view
/// 2, holding the record committed before, and commits a record of its
/// own, which reaches the old primary.
#[test]
fn a_primary_hands_its_view_to_a_member_caught_up() {
    let mut group = caught_up();
    let outputs = group.step(ONE, Input::HandOver(THREE));
    assert_eq!(answer(&outputs), Some(HandOver::Begun { view: 2 }), "{outputs:?}");
    let at = |found: &dyn Fn(&Output) -> bool| outputs.iter().position(found).unwrap();
    let lapsed = at(&|o| matches!(o, Output::Lease { ticks: 0 }));
    let deposed = at(&|o| matches!(o, Output::Role(Role::Backup)));
    let sent = at(&|o| matches!(o, Output::Send { .. }));
    assert!(lapsed < deposed && deposed < sent, "reads lapse, then the database is deposed, then frames go: {outputs:?}");
    group.settle();
    run(&mut group, &ALL, 4, &[]);
    assert_eq!(served(&group.node(THREE).outputs), vec![2], "the member serves its view");
    assert_eq!(group.node(THREE).applied, vec![record("a")], "the member holds the record committed before");
    assert!(assigned(&group.step(THREE, Input::Append(record("b")))));
    group.settle();
    run(&mut group, &ALL, 4, &[]);
    assert!(committed(&group.node(THREE).outputs).contains(&2), "the member commits its own record");
    assert_eq!(group.node(ONE).applied, vec![record("a"), record("b")], "the new primary's record reaches the old");
}

/// Verifies: [EXTENSION] RULES.md D1490. A hand-over is refused at once,
/// the primary serving on, if its member is no member, is the primary, or
/// was not heard within a lease. A backup asked refuses it, as it serves
/// as no primary. The primary then still takes records.
#[test]
fn a_hand_over_is_refused_to_a_member_not_caught_up() {
    let mut group = caught_up();
    assert_eq!(answer(&group.step(ONE, Input::HandOver(ReplicaId(9)))), Some(HandOver::NoMember));
    assert_eq!(answer(&group.step(ONE, Input::HandOver(ONE))), Some(HandOver::Primary));
    assert_eq!(answer(&group.step(TWO, Input::HandOver(THREE))), Some(HandOver::NotServing));
    run(&mut group, &[ONE, TWO], u32::try_from(options().lease_ticks).unwrap() + 3, &[THREE]);
    assert_eq!(answer(&group.step(ONE, Input::HandOver(THREE))), Some(HandOver::Behind), "not heard within a lease");
    assert!(assigned(&group.step(ONE, Input::Append(record("b")))), "serving on");
}

/// Verifies: [EXTENSION] RULES.md D1490. A primary handing its view over
/// takes no record until its member holds every one, and tells none
/// refused. A member that does not come to hold them within a view timeout
/// has the hand-over refused, and the primary takes records again, never
/// having left its view.
#[test]
fn a_hand_over_waits_a_view_timeout_at_most() {
    let mut group = caught_up();
    assert!(assigned(&group.step(ONE, Input::Append(record("b")))));
    group.drop_frames(|f| f.to == THREE);
    let asked = group.step(ONE, Input::HandOver(THREE));
    assert_eq!(answer(&asked), None, "it waits for the member");
    let refused = group.step(ONE, Input::Append(record("c")));
    assert!(!assigned(&refused) && !refused.iter().any(|o| matches!(o, Output::Event(_))), "{refused:?}");
    let from = group.node(ONE).outputs.len();
    run(&mut group, &ALL, u32::try_from(options().view_timeout_ticks).unwrap() + 1, &[THREE]);
    assert_eq!(answer(&group.node(ONE).outputs[from..]), Some(HandOver::Behind));
    assert!(served(&group.node(ONE).outputs[from..]).is_empty() && !group.node(ONE).outputs[from..].contains(&Output::Role(Role::Backup)));
    assert!(assigned(&group.step(ONE, Input::Append(record("d")))), "it takes records again");
}

/// Verifies: [EXTENSION] RULES.md D1490 [VRR §4.2]. A hand-over whose
/// member is lost midway, after the primary gave its view up, ends as any
/// view change whose primary is lost does. The others' timers run out, the
/// next view by number is tried, and its primary serves, holding every
/// record committed.
#[test]
fn a_hand_over_failing_midway_ends_in_a_later_view() {
    let mut group = caught_up();
    assert_eq!(answer(&group.step(ONE, Input::HandOver(THREE))), Some(HandOver::Begun { view: 2 }));
    group.drop_frames(|f| f.to == THREE || f.from == THREE);
    run(&mut group, &[ONE, TWO], 3 * u32::try_from(options().view_timeout_ticks).unwrap(), &[THREE]);
    let later: Vec<u64> = [ONE, TWO].iter().flat_map(|&id| served(&group.node(id).outputs)).filter(|&v| v > 2).collect();
    assert!(!later.is_empty(), "a later view serves");
    let primary = if served(&group.node(ONE).outputs).iter().any(|&v| v > 2) { ONE } else { TWO };
    assert_eq!(group.node(primary).applied.first(), Some(&record("a")));
}

/// The seeds of the sweeps, bounded so `verify` stays quick.
const SEEDS: Range<u64> = 0..20;
/// The seeds of the list appends, each run on real databases.
const APPEND_SEEDS: Range<u64> = 0..6;

/// Verifies: [EXTENSION] RULES.md D1490, D57 [VRR §8.1]. Groups of three
/// whose primary is asked hand-overs at random, through lost and late
/// frames, partitions, crashes, failing disks and lost journals. The
/// checker finds at most one primary each view, no read confirmed once a
/// later view served, and no committed record lost. Each primary that
/// began a hand-over had stopped serving as it returned. After the calm
/// every replica converges on the committed log. Hand-overs were begun.
#[test]
fn groups_handing_their_primacy_over_stay_safe_and_converge() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<Report> = Vec::new();
    let mut failures = Vec::new();
    for seed in SEEDS {
        match simulate(seed, &plans::handing(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    let handed: u64 = reports.iter().map(|r| r.handed_over).sum();
    assert!(handed > 0 && reports.iter().all(|r| r.committed > 0), "hand-overs {handed}: {reports:?}");
}

/// Verifies: [EXTENSION] RULES.md D1490, D25. Groups of three real
/// databases take list appends at SERIALIZABLE on their primary while it
/// is asked hand-overs at random (`Database::hand_over`), through
/// partitions, crashes and lost journals. After the calm every member
/// serves again and holds what the primary holds, and the history of the
/// appends is serializable. Hand-overs were begun, and transactions
/// committed.
#[test]
fn appends_stay_serializable_as_the_primacy_is_handed_over() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<AppendsReport> = Vec::new();
    let mut failures = Vec::new();
    for seed in APPEND_SEEDS {
        match simulate_appends(seed, &plans::handing(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    let handed: u64 = reports.iter().map(|r| r.databases.replication.handed_over).sum();
    assert!(handed > 0 && reports.iter().all(|r| r.committed > 0), "hand-overs {handed}: {reports:?}");
}
