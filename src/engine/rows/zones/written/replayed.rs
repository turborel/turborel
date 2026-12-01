//! Unit tests that a following database's replay widens the zones of the
//! rows it writes (`rows/history.rs`, RULES.md D31, D1502).

use std::sync::Arc;

use super::super::ZONE_ROWS;
use super::super::tests::{TYPES, equal, files, reads, row, warmed};
use crate::engine::rows::{RowTable, TableOptions};
use crate::storage::{RowId, TableStorage};
use crate::txn::{NO_TRANSACTION, Timestamp};

/// Verifies: [DESIGN] RULES.md D31, D1502. A row a following database's
/// replay writes, keeping the version it replaces, widens its zone as a
/// write does. A scan told a condition reads the zone of a row replayed
/// into it, of a value no row of the zone held before, updated and
/// inserted alike, and passes by the zones of no such row.
///
/// Regression test (R-TEST-7). Replay left a row's zone as it was, so a
/// scan told the new value passed the zone by and missed the row.
#[test]
fn a_replayed_row_widens_its_zone() {
    let files = files();
    let table = Arc::new(warmed(RowTable::create(&files, &TYPES, TableOptions::default()).unwrap()));
    let ids: Vec<RowId> = (0..3000).map(|n| table.insert(NO_TRANSACTION, row(n)).unwrap()).collect();
    let (updated, inserted) = (ids[10], ids[2999].checked_add(5).unwrap());
    assert_eq!(updated.checked_div(ZONE_ROWS), Some(0));
    assert_eq!(inserted.checked_div(ZONE_ROWS), ids[2999].checked_div(ZONE_ROWS), "into a zone of rows");
    assert!(!reads(&table, &equal(0, 77_777), updated) && !reads(&table, &equal(0, 88_888), inserted));
    let at: Timestamp = 5;
    table.apply_at(updated, Some(row(77_777)), at).unwrap();
    table.apply_at(inserted, Some(row(88_888)), at).unwrap();
    assert!(reads(&table, &equal(0, 77_777), updated), "the zone of the row updated");
    assert!(reads(&table, &equal(0, 88_888), inserted), "the zone of the row inserted");
    assert!(!reads(&table, &equal(0, 77_777), ids[1500]), "a zone of no such row passed by");
}
