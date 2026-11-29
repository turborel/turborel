//! Unit tests of the zones' rest (`zones/summed.rs`). The zones rest after
//! a pass over every zone due, and after one over every zone with more due
//! again.

use std::sync::Arc;

use super::summed::{REST, nanos};
use super::tests::{TYPES, files, row, warmed};
use super::{MOST_SUMMED, ZONE_ROWS};
use crate::engine::rows::{RowTable, TableOptions};
use crate::storage::{RowId, TableStorage};
use crate::txn::NO_TRANSACTION;

/// A table of `zones` zones, each full of rows, and the ids of its rows.
fn table_of(zones: usize) -> (Arc<RowTable>, Vec<RowId>) {
    let table = Arc::new(warmed(RowTable::create(&files(), &TYPES, TableOptions::default()).unwrap()));
    let rows = u64::try_from(zones).unwrap().checked_mul(ZONE_ROWS).unwrap();
    let ids = (0..rows).map(|n| table.insert(NO_TRANSACTION, row(i128::from(n))).unwrap()).collect();
    (table, ids)
}

/// Verifies: [DESIGN] RULES.md D31, zone maps. Once a pass of the
/// maintenance thread has looked at every zone due, the zones rest, so a
/// write meanwhile leaves work due but asks for no maintenance until the
/// rest is over. MC/DC of the pass's end, every zone not yet looked at
/// since the last rest, pairs a pass looking at fewer zones than one call
/// sums up, which rests them, with one of as many and more due, which does
/// not.
#[test]
fn zones_rest_after_a_pass_over_every_zone_due() {
    let (table, ids) = table_of(MOST_SUMMED.checked_add(1).unwrap());
    // The zones' own clock, not the wall's, so a slow sum up does not end
    // the rest before it is looked at.
    let (first, second) = (0_u64, nanos(REST));
    assert!(table.sum_zones_at(u64::MAX, Some(first)).unwrap());
    assert!(table.zones.wanted_at(first), "more zones due than one call sums up: no rest");
    assert!(table.sum_zones_at(u64::MAX, Some(second)).unwrap());
    assert!(!table.zones.due() && !table.zones.wanted_at(second), "every zone looked at");
    table.update(NO_TRANSACTION, ids[0], row(-1)).unwrap();
    assert!(table.zones.due() && !table.zones.wanted_at(second), "due, but resting");
    assert!(table.zones.wanted_at(second.saturating_add(nanos(REST))), "the rest over");
}

/// Verifies: [DESIGN] RULES.md D31, zone maps. Zones that writes make due
/// again as fast as they are summed up rest once every zone has been looked
/// at since the last rest, though a call finds as many due as it sums up.
/// So the maintenance thread sums each up once a rest, not over and over.
/// MC/DC of the pass's end, with as many due as one call sums up, pairs
/// every zone looked at, which rests them, with not yet, which does not.
#[test]
fn zones_kept_due_rest_after_a_pass_over_every_zone() {
    let zones = MOST_SUMMED.checked_add(1).unwrap();
    let (table, ids) = table_of(zones);
    // The zones' own clock, not the wall's, so a slow sum up does not end
    // the rest before it is looked at.
    let (first, second) = (0_u64, nanos(REST));
    assert!(table.sum_zones_at(u64::MAX, Some(first)).unwrap());
    assert!(table.zones.wanted_at(first), "one zone not looked at yet: no rest");
    // Each zone the first call summed up made due again by a write.
    let zone_ids = usize::try_from(ZONE_ROWS).unwrap();
    for zone in 0..MOST_SUMMED {
        table.update(NO_TRANSACTION, ids[zone.checked_mul(zone_ids).unwrap()], row(-1)).unwrap();
    }
    assert!(table.sum_zones_at(u64::MAX, Some(second)).is_ok());
    assert!(table.zones.due(), "the zones summed last are due still");
    assert!(!table.zones.wanted_at(second), "every one of the {zones} zones looked at: resting");
}
