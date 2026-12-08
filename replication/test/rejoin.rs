//! A replica made again from its journal tells its driver it rejoins as
//! it opens, and that it rejoined once it is normal in a view by its
//! group's word, with the position its database must hold the log through
//! before it serves (RULES.md D4144, D4145) [VRR §4.3].

use turborel_replication::{Input, Lsn, Output, ReplicaId};

use crate::common::{record, run, serving};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);

/// Ticks enough for a view timeout and the view change after it.
const TIMEOUT: u32 = 12;

/// The positions `outputs` told rejoined through.
fn rejoined(outputs: &[Output]) -> Vec<Lsn> {
    outputs.iter().filter_map(|o| if let Output::Rejoined { through } = o { Some(*through) } else { None }).collect()
}

/// Verifies: [DESIGN] RULES.md D4144, D4145 [VRR §4.2, §4.3]. A primary
/// that committed two records crashes and is made again from its journal.
/// It tells `Rejoining` as it opens and nothing rejoined while it waits in
/// a view change. Once the group's next view starts and it is normal in it
/// as a backup, it tells `Rejoined` through both records, so its database
/// serves only once it holds them. The members made new never told either.
#[test]
fn a_primary_made_again_rejoins_once_normal_in_the_view_its_group_started() {
    let mut group = serving(3);
    group.step(ONE, Input::Append(record("a")));
    group.step(ONE, Input::Append(record("b")));
    group.settle();
    let op = Lsn(u64::try_from(group.node(ONE).journal.records().len()).unwrap());
    assert!(op >= Lsn(2_u64), "both records committed: {op:?}");
    assert!(!group.node(THREE).outputs.contains(&Output::Rejoining), "a member made new never rejoins");
    group.crash(ONE, usize::MAX);
    let from = group.node(ONE).outputs.len();
    group.step(ONE, Input::Opened(Lsn(0)));
    let opened = &group.node(ONE).outputs[from..];
    assert!(opened.contains(&Output::Rejoining), "{opened:?}");
    assert!(rejoined(opened).is_empty(), "nothing rejoined in a view change: {opened:?}");
    run(&mut group, &[ONE, TWO, THREE], TIMEOUT, &[]);
    let told = rejoined(&group.node(ONE).outputs[from..]);
    assert!(told.first().is_some_and(|&through| through >= op), "rejoined through what was committed: {told:?}");
    assert!(rejoined(&group.node(TWO).outputs).is_empty(), "a member made new never rejoins");
}

/// Verifies: [DESIGN] RULES.md D4144, D4145 [VRR §4.3]. A backup made
/// again from its journal opens normal in the view it held, and tells
/// `Rejoining`. Cut off from its primary it tells nothing rejoined, though
/// it is normal. Once it hears the primary of its view it tells
/// `Rejoined` through the log it holds, every record committed.
#[test]
fn a_backup_made_again_rejoins_once_it_hears_its_primary() {
    let mut group = serving(3);
    group.step(ONE, Input::Append(record("a")));
    group.settle();
    group.crash(TWO, usize::MAX);
    let from = group.node(TWO).outputs.len();
    group.step(TWO, Input::Opened(Lsn(0)));
    assert!(group.node(TWO).outputs[from..].contains(&Output::Rejoining));
    run(&mut group, &[ONE], 4, &[TWO]);
    assert!(rejoined(&group.node(TWO).outputs[from..]).is_empty(), "nothing heard, nothing rejoined");
    run(&mut group, &[ONE, TWO], 4, &[]);
    let op = Lsn(u64::try_from(group.node(ONE).journal.records().len()).unwrap());
    assert_eq!(rejoined(&group.node(TWO).outputs[from..]), [op], "rejoined once, through the primary's log");
}

/// Verifies: [DESIGN] RULES.md D4314, D4145 [VRR §4.2, §4.3]. A group of
/// three that committed a record is killed whole and made again, and its
/// members change views before any database opens, as a database that
/// replays a long log opens late. The new view's primary, normal in a view
/// it entered by its group's word, tells `Rejoined` through the log once
/// its database opens, as do its backups. Regression test (R-TEST-7): a
/// replica normal as its database opened counted as normal since it was
/// made, so the new view's primary, hearing no primary but itself, never
/// rejoined and took no login.
#[test]
fn a_primary_of_a_view_entered_before_its_database_opened_rejoins() {
    let mut group = serving(3);
    group.step(ONE, Input::Append(record("a")));
    group.settle();
    for id in [ONE, TWO, THREE] {
        group.crash(id, usize::MAX);
    }
    let starts: Vec<usize> = [ONE, TWO, THREE].iter().map(|&id| group.node(id).outputs.len()).collect();
    run(&mut group, &[ONE, TWO, THREE], TIMEOUT, &[]);
    for id in [ONE, TWO, THREE] {
        group.step(id, Input::Opened(Lsn(0)));
    }
    run(&mut group, &[ONE, TWO, THREE], 4, &[]);
    for (id, start) in [ONE, TWO, THREE].into_iter().zip(starts) {
        let outputs = &group.node(id).outputs[start..];
        assert!(outputs.contains(&Output::Rejoining), "{id:?}: {outputs:?}");
        assert!(rejoined(outputs).first().is_some_and(|&through| through >= Lsn(1)), "{id:?} rejoined: {outputs:?}");
    }
}
