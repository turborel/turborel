//! Unit tests of a table's directory of groups read on first use
//! (RULES.md D1496, R-TEST-1), over groups of 2048 frozen as soon as they
//! are due.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Barrier};

use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::disk::shadow::ShadowFileSystem;
use crate::engine::rows::options::{Columns, LoadTo, Places};
use crate::engine::rows::{RowTable, TableFiles, TableOptions};
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::storage::{Row, RowId, TableStorage};
use crate::txn::NO_TRANSACTION;
use crate::value::{DataType, Decimal, Spelled, Value};

const TYPES: [DataType; 2] = [DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }, DataType::varying(20)];
/// Rows written, so two groups and some rows of the tree past them.
const ROWS: i128 = 5000;

fn row(n: i128) -> Row {
    vec![Value::Exact(Decimal::new(n, 0)), Value::Char(format!("v{n}").into())]
}

/// The column store, in groups of 2048, frozen once due.
fn options() -> TableOptions {
    TableOptions {
        columns: Some(Columns {
            group_rows: 2048,
            freeze_rows: 0,
            freeze_delay: 0,
            rewrite_fraction: crate::engine::rows::options::DEFAULT_REWRITE_FRACTION,
            compress: true,
            order: Places::default(),
            bloom: Places::default(),
            pax: false,
            imprints: true,
            sketch: Places::default(),
            load: LoadTo::Tree,
        }),
        ..TableOptions::default()
    }
}

/// A table of `ROWS` rows frozen in groups, in a shadowed file, as a
/// database's are, the ids of its rows, and the table opened again.
fn reopened() -> (Arc<RowTable>, Vec<RowId>, Arc<RowTable>) {
    let crc: Arc<dyn crate::hash::HashFunction> = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let shadows = Arc::new(ShadowFileSystem::new(Arc::new(MemoryFileSystem::new()), Arc::clone(&crc)));
    let pager = Arc::new(Pager::create(&*shadows, std::path::Path::new("/rows"), crc, Pipeline::none(), 4096).unwrap());
    let pool = Arc::new(BufferPool::new(256, Box::new(Clock::new(256))).unwrap());
    let file = pool.add_pager(pager);
    let files = TableFiles::new(pool, file, Arc::new(crate::log::MemoryLog::new())).shadowed(shadows);
    let table = Arc::new(RowTable::create(&files, &TYPES, options()).unwrap());
    let ids: Vec<RowId> = (0..ROWS).map(|n| table.insert(NO_TRANSACTION, row(n)).unwrap()).collect();
    table.gc(1, &mut |_, _, _| true).unwrap();
    while table.maintain(1, true).unwrap() {}
    assert_eq!(table.groups().unwrap().groups.len(), 2);
    // Its count saved, as a checkpoint saves it, so the open makes no pass.
    files.save_counts().unwrap();
    let opened = Arc::new(RowTable::open(&files, table.meta(), &TYPES, options()).unwrap());
    (table, ids, opened)
}

/// The first value of each row a scan gives, in order.
fn scanned(table: &Arc<RowTable>) -> Vec<String> {
    let mut found: Vec<String> = Arc::clone(table).scan(NO_TRANSACTION, &[0]).map(|r| r.unwrap().1[0].to_string()).collect();
    found.sort_unstable();
    found
}

/// Verifies: [DESIGN] RULES.md D1496. A table opened reads nothing of its
/// directory of groups, though it notes where it is stored. Its first scan
/// reads it, and finds every row, as the table did before it was opened
/// again. Its count needs no read, and it is due for maintenance, which
/// a look at reads none of.
#[test]
fn a_table_opened_reads_its_groups_directory_on_first_use() {
    let (table, _, opened) = reopened();
    assert_eq!(opened.frozen.unread.load(Ordering::Acquire), table.frozen.stored(), "noted, not read");
    assert_eq!(opened.frozen.stored(), table.frozen.stored());
    assert_eq!(opened.row_count(), table.row_count());
    assert!(opened.maintenance_due(), "due, so the maintenance job reads it");
    assert_eq!(opened.frozen.unread.load(Ordering::Acquire), table.frozen.stored(), "a count and a look at maintenance read none");
    assert_eq!(scanned(&opened), scanned(&table));
    assert_eq!(opened.frozen.unread.load(Ordering::Acquire), 0, "read by the scan");
    assert_eq!(opened.groups().unwrap().groups.len(), 2);
}

/// Verifies: [DESIGN] RULES.md D1496. A frozen row changed before the
/// directory is read marks its shadow bit, so the read that follows finds
/// its new state alone, once, and the group's other rows as they were.
#[test]
fn a_change_before_the_directory_is_read_is_seen_once() {
    let (_, ids, opened) = reopened();
    opened.update(NO_TRANSACTION, ids[3], row(-3)).unwrap();
    opened.delete(NO_TRANSACTION, ids[4]).unwrap();
    assert_eq!(opened.get(NO_TRANSACTION, ids[3]).unwrap().map(|r| r[1].to_string()), Some("v-3".to_owned()));
    assert!(opened.get(NO_TRANSACTION, ids[4]).unwrap().is_none());
    let found = scanned(&opened);
    assert_eq!(found.len(), ids.len().checked_sub(1).unwrap(), "one row deleted, none twice");
    assert!(found.contains(&"-3".to_owned()) && !found.contains(&"3".to_owned()) && !found.contains(&"4".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D1496. First uses that race, scans, reads
/// by row id and changes of frozen rows, read the directory once between
/// them. Each finds every row, and every change is seen once after.
#[test]
fn racing_first_uses_read_the_groups_directory_once() {
    const RACERS: usize = 6;
    let (_, ids, opened) = reopened();
    let start = Barrier::new(RACERS);
    std::thread::scope(|s| {
        for n in 0..RACERS {
            let (opened, ids, start) = (&opened, &ids, &start);
            s.spawn(move || {
                start.wait();
                match n.checked_rem(3).unwrap() {
                    0 => assert!(scanned(opened).len() >= ids.len().checked_sub(RACERS).unwrap()),
                    1 => assert!(opened.get(NO_TRANSACTION, ids[n]).unwrap().is_some()),
                    _ => opened.update(NO_TRANSACTION, ids[n], row(i128::try_from(n).unwrap().checked_neg().unwrap())).unwrap(),
                }
            });
        }
    });
    let found = scanned(&opened);
    assert_eq!(found.len(), ids.len(), "every row, none twice");
    for n in (2..RACERS).step_by(3) {
        let changed = format!("-{n}");
        assert!(found.contains(&changed) && !found.contains(&n.to_string()), "row {n} changed once");
    }
    assert_eq!(opened.groups().unwrap().groups.len(), 2);
}

/// Verifies: [DESIGN] RULES.md D1496. A table stored with no load open is
/// settled by recovery from its directory's first page, which says it
/// holds no group of a load open, so the directory stays unread. A first
/// page marked, or too short to say, is read whole.
#[test]
fn recovery_leaves_a_directory_of_no_open_load_unread() {
    use crate::storage::Loading;
    let (table, _, opened) = reopened();
    assert!(!opened.stamped_unread().unwrap());
    opened.recovered_loads(&|_| false).unwrap();
    assert_eq!(opened.frozen.unread.load(Ordering::Acquire), table.frozen.stored(), "settled, not read");
    let page = |count: u64| [vec![0; super::super::LINK], count.to_le_bytes().to_vec()].concat();
    assert!(!super::stamped::stamped_head(&page(2)));
    assert!(!super::stamped::stamped_head(&page(1 << 31_u32)), "a count past 31 bits is no mark");
    assert!(super::stamped::stamped_head(&page(2 | 1_u64 << 63_u32)));
    assert!(super::stamped::stamped_head(&[0; 10]), "too short to say");
}
