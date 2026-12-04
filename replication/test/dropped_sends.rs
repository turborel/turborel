//! A backup whose link drops the PREPAREs past its bound (RULES.md D3303).
//! The protocol does not rely on the copies dropped, as the primary sends
//! again at each heartbeat the records past each backup's acknowledgement.

use turborel_replication::capabilities::tags::PREPARE;
use turborel_replication::{Input, ReplicaId};
use turborel_test_support::replication::Group;

use crate::common::{committed, record, serving};

const ONE: ReplicaId = ReplicaId(1);
const TWO: ReplicaId = ReplicaId(2);
const THREE: ReplicaId = ReplicaId(3);

/// Records appended while the link to THREE drops, more than a heartbeat
/// sends again (`resend_records` of the tests, 8).
const RECORDS: usize = 40;
/// Heartbeats, a tick each, enough to send every record again.
const BEATS: u32 = 40;

/// Delivers frames until none waits, every PREPARE to THREE dropped if
/// `dropping`, as a link past its bound drops it.
fn delivered(group: &mut Group, dropping: bool) {
    loop {
        group.drop_frames(|f| dropping && f.to == THREE && f.bytes[0] == PREPARE);
        if !group.deliver() {
            return;
        }
    }
}

/// Verifies: [DESIGN] RULES.md D3303 [VRR §4.1]. The link to one backup
/// drops every PREPARE for a while, as a link past its bound does, while
/// the primary and the other backup go on committing. The backup still
/// hears the primary's COMMITs, so it starts no view change. Once its link
/// takes PREPAREs again it catches up from the records the primary sends
/// again at each heartbeat, and holds every record committed, in order,
/// nothing lost.
#[test]
fn a_backup_whose_link_dropped_prepares_catches_up_with_nothing_lost() {
    let mut group = serving(3);
    let texts: Vec<String> = (0..RECORDS).map(|n| format!("r{n}")).collect();
    for text in &texts {
        group.step(ONE, Input::Append(record(text)));
        group.tick();
        delivered(&mut group, true);
    }
    assert_eq!(committed(&group.node(ONE).outputs).last(), Some(&u64::try_from(RECORDS).unwrap()), "committed meanwhile");
    assert_eq!(group.node(TWO).journal.records().len(), RECORDS);
    assert!(group.node(THREE).journal.records().len() < RECORDS, "the drops held THREE back");
    for _ in 0..BEATS {
        group.tick();
        delivered(&mut group, false);
    }
    let all: Vec<_> = texts.iter().map(|t| record(t)).collect();
    assert_eq!(group.node(THREE).journal.records(), &all[..], "every record, in order");
    assert_eq!(group.node(THREE).applied, all, "every record applied");
}
