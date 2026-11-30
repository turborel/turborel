//! Unit tests of a table opened whose saved zones are read a segment at a
//! time, as a zone of each is first asked for (`zones/unread.rs`, RULES.md
//! D1496).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::super::tests::{TYPES, equal, files, found, reads, row, summed, warmed};
use super::super::{SEGMENT_ZONES, ZONE_ROWS};
use crate::disk::pager::PageId;
use crate::engine::rows::{RowTable, TableFiles, TableOptions};
use crate::storage::{RowId, TableStorage};
use crate::txn::NO_TRANSACTION;

/// Segments of the table `saved` makes, so a row's segment is read apart
/// from another's.
const SEGMENTS: usize = 3;

/// A table of rows valued by their order, filling `SEGMENTS` segments of
/// zones but the last zone, its zones summed up, saved and closed. Gives
/// its meta page and its rows' ids.
fn saved(files: &TableFiles) -> (PageId, Vec<RowId>) {
    let table = Arc::new(warmed(RowTable::create(files, &TYPES, TableOptions::default()).unwrap()));
    let zones = u64::try_from(SEGMENTS.checked_mul(SEGMENT_ZONES).unwrap().checked_sub(1).unwrap()).unwrap();
    let rows = i128::from(zones.checked_mul(ZONE_ROWS).unwrap());
    let ids = (0..rows).map(|n| table.insert(NO_TRANSACTION, row(n)).unwrap()).collect();
    summed(&table, u64::MAX);
    files.save_zones().unwrap();
    (table.meta(), ids)
}

/// The segments of `table` not yet read.
fn unread(table: &RowTable) -> usize {
    table.zones.unread.load(Ordering::Acquire)
}

/// The value of row `n` of the table `saved` makes.
fn value(n: usize) -> i128 {
    i128::try_from(n).unwrap()
}

/// The value row `n` is updated to by the race, its own negated.
fn negated(n: usize) -> i128 {
    value(n).checked_neg().unwrap()
}

/// Verifies: [DESIGN] RULES.md D1496. A table opened reads none of its
/// zones' segments. A write reads the segment of its row's zone alone, as
/// a read asking whether a row is visible to every reader does. The zones
/// read are as saved, known and settled, so a scan told a condition skips
/// at once with no sum up, once it reads every segment left. A regression
/// test (R-TEST-7), it fails if a table opened reads its segments.
#[test]
fn a_table_opened_reads_a_zones_segment_as_it_is_first_asked() {
    let files = files();
    let (meta, ids) = saved(&files);
    let table = Arc::new(RowTable::open(&files, meta, &TYPES, TableOptions::default()).unwrap());
    assert_eq!(unread(&table), SEGMENTS, "none read as it opens");
    let per = SEGMENT_ZONES.checked_mul(usize::try_from(ZONE_ROWS).unwrap()).unwrap();
    table.update(NO_TRANSACTION, ids[per], row(-5)).unwrap();
    assert_eq!(unread(&table), SEGMENTS.checked_sub(1).unwrap(), "the write's segment alone");
    assert!(table.visible_to_all(ids[0], table.visible_mark()), "settled as saved");
    assert_eq!(unread(&table), SEGMENTS.checked_sub(2).unwrap());
    let last = ids.len().checked_sub(1).unwrap();
    assert!(!reads(&table, &equal(0, 10), ids[last]) && reads(&table, &equal(0, value(last)), ids[last]), "known as saved");
    assert_eq!(unread(&table), 0, "a scan told a condition reads every segment left");
    assert!(reads(&table, &equal(0, -5), ids[per]) && reads(&table, &equal(0, value(per)), ids[per]), "the write held");
    assert_eq!(found(&table, NO_TRANSACTION, &equal(0, -5)), ["-5"]);
}

/// Verifies: [DESIGN] RULES.md D1496, D31. A zone written before its
/// segment is read holds both its rows as saved and the row written, and a
/// save after it keeps both. A count reads every segment, its rows those
/// saved settled. The zones of a segment not read are never saved again,
/// so they are as they were. A regression test (R-TEST-7), it fails if a
/// zone's stand-in is saved over its segment, or a write's change of a
/// stand-in is lost as the segment is read.
#[test]
fn a_zone_written_before_its_segment_is_read_holds_both() {
    let files = files();
    let (meta, ids) = saved(&files);
    let opened = || Arc::new(RowTable::open(&files, meta, &TYPES, TableOptions::default()).unwrap());
    let table = opened();
    let late = table.insert(NO_TRANSACTION, row(9_000_000)).unwrap();
    table.update(NO_TRANSACTION, ids[1], row(8_000_000)).unwrap();
    files.save_zones().unwrap();
    drop(table);
    let again = opened();
    let last_but_one = ids.len().checked_sub(2).unwrap();
    for (id, held) in [(ids[1], 8_000_000), (ids[2], 2), (late, 9_000_000), (ids[last_but_one], value(last_but_one))] {
        assert!(reads(&again, &equal(0, held), id), "{held} held");
    }
    assert!(!reads(&again, &equal(0, 9_000_000), ids[3]), "a zone not written as saved, known");
    let (settled, _) = again.zones.settled();
    assert!(settled > 0, "a count reads every segment, its zones settled as saved");
}

/// Verifies: [DESIGN] RULES.md D1496. Writes, scans told a condition and
/// the maintenance job's sums racing to read the segments of a table
/// opened each read a segment once, and every row a scan's condition
/// matches is found, as written, once the writes end and every zone is
/// summed up. MC/DC of the count of zones stale as a segment is read
/// (R-TEST-8) pairs a stand-in read known, counted down here, with one
/// read stale, left counted (`zones/asked.rs`, a sum up resumed).
#[test]
fn racing_first_asks_read_each_segment_once_and_find_every_row() {
    const WRITERS: usize = 4;
    let files = files();
    let (meta, ids) = saved(&files);
    let table = Arc::new(RowTable::open(&files, meta, &TYPES, TableOptions::default()).unwrap());
    let per = ids.len().checked_div(WRITERS).unwrap();
    let ids = &ids;
    std::thread::scope(|s| {
        for w in 0..WRITERS {
            let table = &table;
            s.spawn(move || {
                let span = (w.checked_mul(per).unwrap(), w.checked_add(1).unwrap().checked_mul(per).unwrap());
                for n in (span.0..span.1).step_by(997) {
                    table.update(NO_TRANSACTION, ids[n], row(negated(n))).unwrap();
                }
            });
        }
        let reader = &table;
        s.spawn(move || assert!(reads(reader, &equal(0, 3), ids[0])));
        s.spawn(move || assert!(reader.maintain(u64::MAX, true).is_ok()));
    });
    assert_eq!(unread(&table), 0);
    summed(&table, u64::MAX);
    for n in (0..WRITERS.checked_mul(per).unwrap()).step_by(997) {
        assert_eq!(found(&table, NO_TRANSACTION, &equal(0, negated(n))), [negated(n).to_string()]);
        assert!(found(&table, NO_TRANSACTION, &equal(0, value(n))).is_empty() || n == 0, "{n} as written");
    }
    assert_eq!(table.zones.stale.load(Ordering::Acquire), 0, "every zone summed up, its count right");
}
