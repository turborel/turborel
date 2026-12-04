//! A range's log knows a record committed only by a sync of the view it
//! was appended in (RULES.md D3102, D3105).

use std::collections::BTreeMap;

use turborel_replication::Lsn;

use super::super::service_log::Unsynced;

/// Records at 36 and 37 appended in view 1 and the one at 38 in view 2,
/// none yet synced, past a claim at 35.
fn appended() -> Unsynced {
    let records = BTreeMap::from([(Lsn(36_u64), (1_u64, false)), (Lsn(37_u64), (1_u64, false)), (Lsn(38_u64), (2_u64, false))]);
    Unsynced { records, floor: Lsn(35_u64) }
}

/// Verifies: [EXTENSION] RULES.md D3102, D3105. A sync through a record
/// asks each view whose records it covers, at that view's last record, in
/// the order appended, so a record of a view that ended is asked of its
/// own view and is in doubt rather than taken as committed.
#[test]
fn a_sync_asks_each_view_of_the_records_it_covers() {
    let unsynced = appended();
    assert_eq!(unsynced.asks(Lsn(38_u64)), Some(vec![(Lsn(37_u64), 1_u64), (Lsn(38_u64), 2_u64)]));
    assert_eq!(unsynced.asks(Lsn(36_u64)), Some(vec![(Lsn(36_u64), 1_u64)]));
    assert_eq!(unsynced.asks(Lsn(35_u64)), Some(Vec::new()), "a record before the claim is settled");
    assert_eq!(unsynced.asks(Lsn(39_u64)), None, "no record was appended at 39");
}

/// Verifies: [EXTENSION] RULES.md D3102. A later view committed past the
/// records of an earlier one settles its own records alone, so those of
/// the view that ended are still asked of it; once their own view answers
/// they are settled and let go.
#[test]
fn a_later_views_commit_settles_only_its_own_records() {
    let mut unsynced = appended();
    unsynced.synced(2_u64, Lsn(40_u64));
    assert_eq!(unsynced.asks(Lsn(38_u64)), Some(vec![(Lsn(37_u64), 1_u64)]));
    assert_eq!(unsynced.floor, Lsn(35_u64), "nothing before the view 1 records is let go");
    unsynced.synced(1_u64, Lsn(37_u64));
    assert_eq!(unsynced.asks(Lsn(38_u64)), Some(Vec::new()));
    assert_eq!(unsynced.floor, Lsn(38_u64));
    assert!(unsynced.records.is_empty());
}
