//! A new member seeded from a backup and the archive (RULES.md D1492,
//! D1493). Its journal holds the records they held, its database holding
//! them, and no state. It recovers from the group, which checks the records
//! against the primary's log. One that agrees takes only the records after
//! and fetches no state. One whose records the primary's log no longer
//! reaches, or reaches only at the last, fetches the state. One that holds
//! a record otherwise, or records past the primary's log, is another
//! group's, refused and retired.

use std::ops::Range;
use std::sync::Arc;

use turborel_replication::{Input, Lsn, Output, Recovered, ReplicaEvent, ReplicaId};
use turborel_test_support::replication::sim::{Report, plans, simulate};
use turborel_test_support::replication::{Group, Make};

use crate::common::{make_vr, record, run, serving};

const ONE: ReplicaId = ReplicaId(1);
const THREE: ReplicaId = ReplicaId(3);
const ALL: [ReplicaId; 3] = [ONE, ReplicaId(2), THREE];

/// The seeds of the seeding plan run.
const SEEDS: Range<u64> = 0..20;

/// A group of three whose first serves, holding `a`, `b` and `c`
/// committed and delivered everywhere.
fn holding_three() -> Group {
    let mut group = serving(3);
    for text in ["a", "b", "c"] {
        group.step(ONE, Input::Append(record(text)));
    }
    group.settle();
    run(&mut group, &ALL, 4, &[]);
    group
}

/// A journal seeded with `texts` from position 1, each given its database.
fn seeded(texts: &[&str]) -> Recovered {
    let records: Vec<turborel_replication::Record> = texts.iter().map(|t| record(t)).collect();
    let delivered = Lsn(u64::try_from(records.len()).unwrap());
    Recovered { records, delivered, ..Recovered::default() }
}

/// Whether replica `id` asked for the state among its outputs from the
/// `from`th on.
fn fetched(group: &Group, id: ReplicaId, from: usize) -> bool {
    group.node(id).outputs[from..].iter().any(|o| matches!(o, Output::FetchState { .. }))
}

/// Verifies: [EXTENSION] RULES.md D1492, D1493. A member seeded with the
/// group's first records recovers from the group, the records it holds the
/// primary's. It fetches no state, and its database is given the records
/// after, so it holds the committed log.
#[test]
fn a_member_seeded_with_the_groups_records_takes_only_the_rest() {
    let mut group = holding_three();
    let from = group.node(THREE).outputs.len();
    group.seed(THREE, seeded(&["a", "b"]));
    run(&mut group, &ALL, 6, &[]);
    assert!(!fetched(&group, THREE, from), "{:?}", &group.node(THREE).outputs[from..]);
    assert!(group.node(THREE).outputs[from..].iter().any(|o| matches!(o, Output::Event(ReplicaEvent::Recovered { .. }))));
    assert_eq!(group.node(THREE).applied, vec![record("a"), record("b"), record("c")]);
}

/// Verifies: [DESIGN] RULES.md D1493. A member seeded with records the
/// group holds otherwise is refused at the first position they differ,
/// told `Foreign`, and retired, its database serving nothing. It takes no
/// state, and no part.
#[test]
fn a_member_seeded_from_another_groups_backup_is_refused() {
    let mut group = holding_three();
    let from = group.node(THREE).outputs.len();
    group.seed(THREE, seeded(&["a", "x"]));
    run(&mut group, &ALL, 6, &[]);
    let outputs = &group.node(THREE).outputs[from..];
    assert!(outputs.contains(&Output::Event(ReplicaEvent::Foreign { at: Lsn(2) })), "{outputs:?}");
    assert!(outputs.contains(&Output::Retire) && !fetched(&group, THREE, from), "{outputs:?}");
}

/// Verifies: [DESIGN] RULES.md D1493 [VRR §4.2]. A member seeded with more
/// records than the group's log holds shares no position with the
/// primary's log past its end. It is refused at the first position past
/// that end, told `Foreign`, and retired, not left waiting. It takes no
/// state. Regression test (R-TEST-7). It waited for the operator.
#[test]
fn a_member_seeded_past_the_primarys_log_is_refused() {
    let mut group = holding_three();
    let from = group.node(THREE).outputs.len();
    group.seed(THREE, seeded(&["a", "b", "c", "d", "e"]));
    run(&mut group, &ALL, 6, &[]);
    let outputs = &group.node(THREE).outputs[from..];
    assert!(outputs.contains(&Output::Event(ReplicaEvent::Foreign { at: Lsn(4) })), "{outputs:?}");
    assert!(outputs.contains(&Output::Retire) && !fetched(&group, THREE, from), "{outputs:?}");
}

/// Verifies: [DESIGN] RULES.md D1492, D1493. A seed the primary's log no
/// longer reaches, a gap between the archive and the live log, falls back
/// to fetching the state, as a member behind does. So does one whose last
/// record is the primary's log's first let go, which cannot be checked.
#[test]
fn a_seed_the_live_log_does_not_reach_fetches_the_state() {
    for texts in [&["a"][..], &["a", "b"][..]] {
        let mut group = holding_three();
        group.step(ONE, Input::Retain(Lsn(2)));
        let from = group.node(THREE).outputs.len();
        group.seed(THREE, seeded(texts));
        run(&mut group, &ALL, 6, &[]);
        assert!(fetched(&group, THREE, from), "seeded with {texts:?}: {:?}", &group.node(THREE).outputs[from..]);
    }
}

/// Verifies: [DESIGN] RULES.md D1492, D1493, D57 [VRR §4.3] [VRR §8.1].
/// Groups of three whose members' journals are lost at crashes, half of
/// them seeded instead with the group's first records committed, as from
/// a backup and the archive, while the primacy is handed over at random.
/// Through lost and late frames, partitions and crashes, the checker
/// finds at most one primary each view and no committed record lost, and
/// after the calm every replica converges on the committed log, the
/// seeded ones among them. Members were seeded.
#[test]
fn groups_whose_members_are_seeded_stay_safe_and_converge() {
    let make: Make = Arc::new(make_vr);
    let mut reports: Vec<Report> = Vec::new();
    let mut failures = Vec::new();
    for seed in SEEDS {
        match simulate(seed, &plans::seeding(), &make) {
            Ok(report) => reports.push(report),
            Err(why) => failures.push(why),
        }
    }
    assert!(failures.is_empty(), "{} seeds failed:\n{}", failures.len(), failures.join("\n"));
    let seeded: u64 = reports.iter().map(|r| r.seeded).sum();
    assert!(seeded > 0 && reports.iter().all(|r| r.committed > 0), "seeded {seeded}: {reports:?}");
}
