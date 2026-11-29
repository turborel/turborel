//! Unit tests of a load's group given by column (`records.rs`,
//! `stamped.rs`, `loaded.rs`, RULES.md D1148). It reads back as the rows,
//! and its extent is the one of the same rows given as rows.

use super::*;
use crate::disk::block::{BlockFile, BlockOptions};
use crate::engine::rows::SegmentPlace;
use crate::engine::rows::options::LoadTo;
use crate::storage::lanes::Records;
use crate::storage::{Loaded, Loading};

/// A pager file in memory and the tables' files in it, their loads
/// writing their groups to segments of their own.
fn segmented() -> TableFiles {
    let fs = Arc::new(MemoryFileSystem::new());
    let hash = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Arc::new(Pager::create(&*fs, std::path::Path::new("/rows"), hash.clone(), Pipeline::none(), 4096).unwrap());
    let pool = Arc::new(BufferPool::new(256, Box::new(Clock::new(256))).unwrap());
    let file = pool.add_pager(pager);
    let place = SegmentPlace::new(fs, std::path::PathBuf::from("/segments"), hash).unwrap();
    TableFiles::new(pool, file, Arc::new(MemoryLog::new())).segmented(Arc::new(place))
}

/// Row `n`, with a key of fifty values, null in every ninth row, so sorted
/// by it rows tie and nulls sort high, and a text of its own.
fn tied(n: i128) -> Row {
    let k = if n % 9 == 4 { Value::Null } else { Value::Exact(Decimal::new(n % 50, 0)) };
    vec![k, Value::Char(format!("v{n}").into())]
}

/// The records of each column of `rows`, as a load gives them.
fn columns_of(rows: &[Row]) -> Vec<Records> {
    let mut out = vec![Records::default(); TYPES.len()];
    for (n, row) in rows.iter().enumerate() {
        for ((records, v), t) in out.iter_mut().zip(row).zip(&TYPES) {
            if n % 8 == 0 {
                records.nulls.push(0);
            }
            if v.is_null() {
                records.nulls[n >> 3_u32] |= 1 << (n % 8);
            } else {
                records.bytes.extend_from_slice(&t.encode_record(v).unwrap());
            }
            records.ends.push(u32::try_from(records.bytes.len()).unwrap());
        }
    }
    out
}

/// A table of files of its own, loading straight to groups of 2048 rows,
/// sorted by its key if `sorted`. Transaction 10 writes `rows` as one
/// group, of their records if `by_records`, as an extent if `whole`. Gives
/// the table and what the load gave back.
fn loaded(rows: &[Row], (sorted, by_records, whole): (bool, bool, bool)) -> (Arc<RowTable>, Loaded) {
    let mut options = options(0);
    if let Some(columns) = options.columns.as_mut() {
        columns.load = LoadTo::Groups;
        columns.order = Places::of(if sorted { &[0] } else { &[] });
    }
    let table = Arc::new(RowTable::create(&segmented(), &TYPES, options).unwrap());
    table.begin(10, 1).unwrap();
    assert_eq!(table.begin_load(10, true).unwrap(), Some(2048));
    let made = if by_records { table.insert_records(10, &columns_of(rows), whole) } else { table.insert_group(10, rows, whole) };
    (table, made.unwrap().unwrap())
}

/// The rows `table` gives transaction 10, each with its id, by id.
fn read(table: &Arc<RowTable>) -> Vec<(RowId, String)> {
    let mut all: Vec<(RowId, String)> =
        Arc::clone(table).scan(10, &[0, 1]).map(|r| r.unwrap()).map(|(id, r)| (id, format!("{r:?}"))).collect();
    all.sort();
    all
}

/// Verifies: [DESIGN] RULES.md D1148, D1145, D1146, a load's group given by
/// column. It reads back as its rows, each by its id, its ids those of the
/// rows in order. Its extent is the extent of the same rows given as rows,
/// byte for byte, sorted by a column of ties and nulls or not. A group
/// written to pages, not whole, gives no extent and reads back alike.
#[test]
fn a_group_of_records_reads_back_and_is_logged_as_its_rows() {
    let rows: Vec<Row> = (0..2000).map(tied).collect();
    for sorted in [false, true] {
        let (of_rows, by_rows) = loaded(&rows, (sorted, false, true));
        let (of_records, by_records) = loaded(&rows, (sorted, true, true));
        assert_eq!(by_records.ids, by_rows.ids, "sorted {sorted}");
        let extent = by_records.extent.as_ref().unwrap();
        assert_eq!(Some(extent), by_rows.extent.as_ref(), "sorted {sorted}: the extent of its rows");
        let expected: Vec<(RowId, String)> = by_rows.ids.iter().zip(&rows).map(|(&id, r)| (id, format!("{r:?}"))).collect();
        assert_eq!(read(&of_records), expected, "sorted {sorted}");
        assert_eq!(read(&of_rows), expected);
        let (on_pages, by_pages) = loaded(&rows, (sorted, true, false));
        assert!(by_pages.extent.is_none() && by_pages.held.is_none(), "written to pages");
        assert_eq!(read(&on_pages), expected, "sorted {sorted}, on pages");
    }
}

/// Verifies: [DESIGN] RULES.md D1148, R-ERR-2, records refused. Columns
/// given that are not one of each column of the table are refused with
/// SQLCODE -910. A transaction not loading straight to groups is given none.
#[test]
fn records_not_of_the_table_are_refused() {
    let rows: Vec<Row> = (0..10).map(tied).collect();
    let (table, _) = loaded(&rows, (false, true, true));
    let columns = columns_of(&rows);
    assert_eq!(table.insert_records(10, &columns[..1], true).err().map(|e| e.code), Some(Code::Api));
    table.begin(11, 1).unwrap();
    assert!(table.insert_records(11, &columns, true).unwrap().is_none(), "not loading");
}

/// Verifies: [DESIGN] RULES.md D1146, D31, R-TEST-7, a load's group written
/// again. A group a load wrote as an extent, once most of its rows are
/// changed, is written again to the table's pages, as no new page can be
/// made in a segment. Its rows read back as changed. Before the fix the
/// rewrite asked for a new page of the segment and failed with SQLCODE
/// -910 at every pass of maintenance.
#[test]
fn a_loaded_group_is_written_again_to_the_tables_pages() {
    let rows: Vec<Row> = (0..2000).map(tied).collect();
    let (table, made) = loaded(&rows, (false, false, true));
    assert!(made.extent.is_some(), "written as an extent");
    table.validate(10, 2).unwrap();
    table.commit(10, 2);
    ended(&table, 3);
    table.begin(11, 3).unwrap();
    for &id in &made.ids[..1500] {
        table.update(11, id, tied(-1)).unwrap();
    }
    table.validate(11, 4).unwrap();
    table.commit(11, 4);
    ended(&table, 5);
    let directory = table.frozen.directory().unwrap();
    assert_eq!(directory.groups.len(), 1, "one group");
    assert!(directory.groups[0].extent.is_none(), "on the table's pages");
    let mut all: Vec<(RowId, Row)> = Arc::clone(&table).scan(NO_TRANSACTION, &[0, 1]).map(|r| r.unwrap()).collect();
    all.sort_by_key(|(id, _)| *id);
    let expected: Vec<String> = (0..2000).map(|n| format!("{:?}", if n < 1500 { tied(-1) } else { tied(n) })).collect();
    assert_eq!(all.iter().map(|(_, r)| format!("{r:?}")).collect::<Vec<_>>(), expected);
}

/// The number the pool gives the next file registered with it.
fn next_file(table: &RowTable) -> u32 {
    let hash = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let (fs, path) = (MemoryFileSystem::new(), std::path::Path::new("/probe"));
    let blocks = Arc::new(BlockFile::create(&fs, path, hash, Pipeline::none(), BlockOptions::default()).unwrap());
    table.pool.add_held_blocks(&blocks).0
}

/// Verifies: [DESIGN] RULES.md D1235, D805, R-TEST-7, a load's extent read
/// back. Its rows are read back as often as asked, each time the same, and
/// the reads share one file of the pool, whose files are never given back.
/// Before the fix each read registered a file of its own, so a standby
/// replaying loads used up the pool's files.
#[test]
fn a_loads_extent_read_back_takes_one_file_of_the_pool() {
    let rows: Vec<Row> = (0..200).map(tied).collect();
    let (table, made) = loaded(&rows, (false, false, true));
    let extent = made.extent.unwrap();
    let read_back = table.rows_of_extent(&extent).unwrap();
    assert_eq!(read_back.len(), rows.len(), "every row read back");
    let first = format!("{read_back:?}");
    let before = next_file(&table);
    for _ in 0..50_u32 {
        assert_eq!(format!("{:?}", table.rows_of_extent(&extent).unwrap()), first, "read back alike");
    }
    assert_eq!(next_file(&table), before.checked_add(1).unwrap(), "no file registered but the probe");
}
