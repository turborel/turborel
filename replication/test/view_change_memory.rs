//! What a view change holds in memory (RULES.md D3302). A DOVIEWCHANGE is
//! encoded once in its view and sent again as the same shared bytes, and
//! the new primary lets go every log it gathers but the best.

use std::sync::Arc;

use turborel_replication::capabilities::tags::DO_VIEW_CHANGE;
use turborel_replication::{Input, Output, ReplicaId};
use turborel_test_support::replication::Group;

use crate::common::{record, serving};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);
const FOUR: ReplicaId = ReplicaId(4);
const FIVE: ReplicaId = ReplicaId(5);

/// Ticks enough for a view change to begin, after 10, and its
/// DOVIEWCHANGE to be sent again at heartbeats every 2, but not for the
/// view change to time out in turn, after 10 more.
const TICKS: u32 = 16;
/// Ticks enough for a view change to begin and gather its DOVIEWCHANGEs.
const GATHERED: u32 = 13;

/// The bytes of a record of the tests, long enough to tell in a count.
fn long(text: &str) -> String {
    text.repeat(1000)
}

/// Ticks `ids` `times` times each, delivering frames between but those
/// to or from ONE and the DOVIEWCHANGEs to TWO from `withheld`.
fn ticked(group: &mut Group, ids: &[ReplicaId], times: u32, withheld: &[ReplicaId]) {
    for _ in 0..times {
        for &id in ids {
            group.step(id, Input::Tick);
        }
        loop {
            group.drop_frames(|f| {
                f.from == ONE || f.to == ONE || (f.to == TWO && withheld.contains(&f.from) && f.bytes[0] == DO_VIEW_CHANGE)
            });
            if !group.deliver() {
                break;
            }
        }
    }
}

/// The DOVIEWCHANGEs `from` sent to TWO.
fn sent_to_two(group: &Group, from: ReplicaId) -> Vec<Arc<[u8]>> {
    let frames = group
        .node(from)
        .outputs
        .iter()
        .filter_map(|o| if let Output::Send { to, frame } = o { (*to == TWO).then_some(frame) } else { None });
    frames.filter(|f| f[0] == DO_VIEW_CHANGE).cloned().collect()
}

/// Verifies: [DESIGN] RULES.md D3302 [VRR §4.2 step 2]. A backup whose
/// DOVIEWCHANGE never reaches the next primary sends it again at each
/// heartbeat, and each time the same bytes, encoded once in its view and
/// shared, not its window encoded again. Without the frame kept, each
/// heartbeat encodes and holds another copy of the window.
#[test]
fn a_doviewchange_sent_again_is_the_same_bytes() {
    let mut group = serving(3);
    group.step(ONE, Input::Append(record(&long("a"))));
    group.settle();
    ticked(&mut group, &[TWO, THREE], TICKS, &[THREE]);
    let sent = sent_to_two(&group, THREE);
    assert!(sent.len() >= 2, "sent again: {}", sent.len());
    for (n, frame) in sent.iter().enumerate() {
        let first = sent.iter().find(|f| f[..] == frame[..]).unwrap();
        assert!(Arc::ptr_eq(first, frame), "DOVIEWCHANGE {n} encoded again");
    }
    assert!(sent.windows(2).any(|w| Arc::ptr_eq(&w[0], &w[1])), "none sent again as one frame");
}

/// Verifies: [DESIGN] RULES.md D3302, D3308 [VRR §4.2 step 3]. The next
/// primary of a group of five holds its own log and that of a member
/// behind it, the third DOVIEWCHANGE it waits for withheld. It lets the
/// shorter log go, holding nothing beyond its own window, and once the
/// third comes it completes the view with every committed record kept.
/// Without the logs let go, the member's log stays held beside its own.
#[test]
fn the_next_primary_holds_only_the_best_log() {
    let mut group = serving(5);
    group.step(ONE, Input::Append(record(&long("a"))));
    group.settle();
    let behind = |f: &turborel_test_support::replication::Frame| f.to == FOUR || f.to == FIVE;
    group.step(ONE, Input::Append(record(&long("b"))));
    loop {
        group.drop_frames(behind);
        if !group.deliver() {
            break;
        }
    }
    ticked(&mut group, &[TWO, THREE, FOUR, FIVE], GATHERED, &[THREE, FIVE]);
    assert!(sent_to_two(&group, FOUR).iter().any(|f| f.len() > 1000), "FOUR's DOVIEWCHANGE carries its log");
    assert!(group.node(TWO).outputs.iter().all(|o| !matches!(o, Output::Role(turborel_replication::Role::Primary { view: 1 }))));
    assert_eq!(group.node(TWO).consensus.held_beyond(), 0, "the shorter log let go");
    ticked(&mut group, &[TWO, THREE, FOUR, FIVE], TICKS, &[]);
    let kept = [record(&long("a")), record(&long("b"))];
    assert_eq!(group.node(FOUR).journal.records(), &kept);
}
