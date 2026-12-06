//! Unit tests of runs of small groups merged into full ones (RULES.md
//! D3854, R-TEST-1), over a load straight to groups of 2048 sent in
//! batches of 512.

use std::sync::Arc;

use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::{Encoding, EncodingId, Encodings, Pipeline};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::engine::rows::options::{Columns, LoadTo, Places};
use crate::engine::rows::sealing::Sealing;
use crate::engine::rows::{RowTable, SegmentPlace, TableFiles, TableOptions};
use crate::error::Result;
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::log::MemoryLog;
use crate::storage::{Loading, Row, RowId, TableStorage};
use crate::txn::{NO_TRANSACTION, TxId};
use crate::value::{DataType, Decimal, Spelled, Value};

const TYPES: [DataType; 2] = [DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }, DataType::varying(20)];
/// Rows of a full group.
const GROUP: usize = 2048;
/// Rows of each batch a load is sent.
const BATCH: usize = 512;

fn row(n: i128) -> Row {
    vec![Value::Exact(Decimal::new(n, 0)), Value::Char(format!("v{n}").into())]
}

/// A table of the column store in groups of `GROUP`, loading straight to
/// groups.
fn table() -> Arc<RowTable> {
    let fs = MemoryFileSystem::new();
    let pager = Arc::new(
        Pager::create(&fs, std::path::Path::new("/rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap(),
    );
    let pool = Arc::new(BufferPool::new(1024, Box::new(Clock::new(1024))).unwrap());
    let file = pool.add_pager(pager);
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    Arc::new(RowTable::create(&files, &TYPES, options()).unwrap())
}

/// An encryption, near enough, that flips every byte, so no chunk of a
/// table sealed by it is read where its page lies.
struct Flip;

impl Encoding for Flip {
    fn id(&self) -> EncodingId {
        EncodingId(77)
    }
    fn name(&self) -> &'static str {
        "flip"
    }
    fn overhead(&self, _: &str) -> usize {
        0
    }
    fn confidential(&self) -> bool {
        true
    }
    fn encode(&self, _: u64, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        out.extend(input.iter().map(|b| !b));
        Ok(())
    }
    fn decode(&self, _: u64, input: &[u8], out: &mut Vec<u8>) -> Result<()> {
        out.extend(input.iter().map(|b| !b));
        Ok(())
    }
}

/// A table as `table` makes, its pages sealed by `Flip`.
fn sealed() -> Arc<RowTable> {
    let fs = MemoryFileSystem::new();
    let pager = Arc::new(
        Pager::create(&fs, std::path::Path::new("/rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap(),
    );
    let pool = Arc::new(BufferPool::new(1024, Box::new(Clock::new(1024))).unwrap());
    let file = pool.add_pager(pager);
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new()));
    let encodings = Arc::new(Encodings::default());
    encodings.add(Arc::new(Flip)).unwrap();
    let table = RowTable::create(&files, &TYPES, options()).unwrap();
    Arc::new(table.sealed(Sealing::named(encodings, "flip")).unwrap())
}

/// A table as `table` makes, its loads' groups written to segments of
/// its own in `fs`, and their place.
fn segmented() -> (Arc<RowTable>, Arc<SegmentPlace>, Arc<MemoryFileSystem>) {
    let fs = Arc::new(MemoryFileSystem::new());
    let hash = Arc::new(Crc::new(CRC32_ISCSI).unwrap());
    let pager = Arc::new(Pager::create(&*fs, std::path::Path::new("/rows"), hash.clone(), Pipeline::none(), 4096).unwrap());
    let pool = Arc::new(BufferPool::new(1024, Box::new(Clock::new(1024))).unwrap());
    let file = pool.add_pager(pager);
    let fs_dyn: Arc<dyn FileSystem> = fs.clone();
    let place = Arc::new(SegmentPlace::new(fs_dyn, std::path::PathBuf::from("/segments"), hash).unwrap());
    let files = TableFiles::new(pool, file, Arc::new(MemoryLog::new())).segmented(Arc::clone(&place));
    (Arc::new(RowTable::create(&files, &TYPES, options()).unwrap()), place, fs)
}

/// The column store's options of these tests.
fn options() -> TableOptions {
    TableOptions {
        columns: Some(Columns {
            group_rows: u32::try_from(GROUP).unwrap(),
            freeze_rows: 0,
            freeze_delay: 0,
            rewrite_fraction: crate::engine::rows::options::DEFAULT_REWRITE_FRACTION,
            compress: true,
            order: Places::default(),
            bloom: Places::default(),
            pax: false,
            imprints: true,
            sketch: Places::default(),
            load: LoadTo::Groups,
        }),
        ..TableOptions::default()
    }
}

/// Transaction `tx`, begun at `at`, loads `batches` batches of `BATCH`
/// rows from row `from` on, each its own group, and commits at `at` + 1,
/// its load ended. Gives the rows' ids.
fn loaded(table: &RowTable, tx: TxId, at: u64, (from, batches): (usize, usize)) -> Vec<RowId> {
    loaded_by(table, (tx, at), (from, batches, BATCH))
}

/// The segments in `fs`.
fn segments(fs: &MemoryFileSystem) -> Vec<std::path::PathBuf> {
    let mut all = fs.read_dir(std::path::Path::new("/segments")).unwrap();
    all.sort();
    all
}

/// As `loaded`, of batches of `size` rows.
fn loaded_by(table: &RowTable, (tx, at): (TxId, u64), (from, batches, size): (usize, usize, usize)) -> Vec<RowId> {
    table.begin(tx, at).unwrap();
    assert_eq!(table.begin_load(tx, true).unwrap(), Some(GROUP));
    let mut ids = Vec::new();
    for b in 0..batches {
        let first = b.checked_mul(size).and_then(|o| o.checked_add(from)).unwrap();
        let rows: Vec<Row> = (first..first.checked_add(size).unwrap()).map(|n| row(i128::try_from(n).unwrap())).collect();
        ids.extend(table.insert_group(tx, &rows, true).unwrap().unwrap().ids);
    }
    let end = at.checked_add(1).unwrap();
    table.validate(tx, end).unwrap();
    table.commit(tx, end);
    table.end_load(tx);
    ids
}

/// Maintenance with every snapshot at or after `horizon`.
fn ended(table: &RowTable, horizon: u64) {
    table.gc(horizon, &mut |_, _, _| true).unwrap();
    while table.maintain(horizon, true).unwrap() {}
}

/// The rows of each group, in row id order.
fn sizes(table: &RowTable) -> Vec<u32> {
    table.groups().unwrap().groups.iter().map(|e| e.summary.rows).collect()
}

/// Each row `tx` sees, with its id, by id.
fn seen(table: &Arc<RowTable>, tx: TxId) -> Vec<(RowId, String)> {
    let mut all: Vec<(RowId, String)> =
        Arc::clone(table).scan(tx, &[0, 1]).map(|r| r.unwrap()).map(|(id, r)| (id, format!("{r:?}"))).collect();
    all.sort();
    all
}

/// Verifies: [DESIGN] (RULES.md D3854) a load sent in batches of a
/// quarter of a group leaves groups of that size, which maintenance merges
/// four at a time into groups of the full size once they are committed
/// before every snapshot. Every row reads back with its id as before.
#[test]
fn a_loads_small_groups_are_merged_into_full_ones() {
    let table = table();
    loaded(&table, 10, 1, (0, 8));
    assert_eq!(sizes(&table), [512; 8]);
    let before = seen(&table, NO_TRANSACTION);
    ended(&table, 3);
    assert_eq!(sizes(&table), [2048, 2048]);
    assert_eq!(seen(&table, NO_TRANSACTION), before);
    assert_eq!(table.count_newest().unwrap(), 8 * 512);
}

/// Verifies: [DESIGN] (RULES.md D3854) while a load is under way the run
/// that ends the directory is not merged, as the load may yet add to it,
/// though a full run before it is. Once no load is under way, it is.
#[test]
fn the_last_run_waits_while_a_load_is_under_way() {
    let table = table();
    loaded(&table, 10, 1, (0, 6));
    table.begin(11, 3).unwrap();
    assert_eq!(table.begin_load(11, true).unwrap(), Some(GROUP));
    ended(&table, 3);
    assert_eq!(sizes(&table), [2048, 512, 512], "a full run merged, the last one waiting");
    table.end_load(11);
    ended(&table, 3);
    assert_eq!(sizes(&table), [2048, 1024]);
}

/// Verifies: [DESIGN] (RULES.md D3854) the groups of a table placed in
/// segments are merged into extents appended to a segment, as a load's
/// groups are written, none to the table's pages. Once a checkpoint's
/// capture finds the directory naming only the new segment, its sweep
/// removes the segments of the groups replaced, and every row reads back
/// as before.
#[test]
fn a_merge_writes_to_a_segment_and_frees_the_ones_it_replaced() {
    let (table, place, fs) = segmented();
    loaded(&table, 10, 1, (0, 8));
    let before = seen(&table, NO_TRANSACTION);
    let loads = segments(&fs);
    assert_ne!(loads.len(), 0);
    ended(&table, 3);
    assert_eq!(sizes(&table), [2048, 2048]);
    assert!(table.groups().unwrap().groups.iter().all(|e| e.extent.is_some()), "each merged group in a segment");
    place.capture();
    place.sweep();
    let after = segments(&fs);
    assert!(after.iter().all(|p| !loads.contains(p)), "the load's segments removed, {loads:?} then {after:?}");
    assert_eq!(after.len(), 1);
    assert_eq!(seen(&table, NO_TRANSACTION), before);
}

/// Verifies: [DESIGN] (RULES.md D3854) while a load is under way each
/// call of maintenance merges one run at most, so the merges follow the
/// load at its pace, and every run full by then is merged in the end.
#[test]
fn a_load_under_way_is_followed_one_run_a_call() {
    let table = table();
    loaded(&table, 10, 1, (0, 16));
    table.begin(11, 3).unwrap();
    assert_eq!(table.begin_load(11, true).unwrap(), Some(GROUP));
    table.gc(3, &mut |_, _, _| true).unwrap();
    let mut before = sizes(&table).len();
    while table.maintain(3, true).unwrap() {
        let now = sizes(&table).len();
        assert!(before.saturating_sub(now) <= 3, "one run of four merged a call, {before} groups to {now}");
        before = now;
    }
    assert_eq!(sizes(&table), [2048, 2048, 2048, 512, 512, 512, 512], "the last run waits for the load");
    table.end_load(11);
}

/// Verifies: [DESIGN] (RULES.md D3854) a run of small groups followed by
/// a full group can grow no further, so it is merged while a load is under
/// way, though it does not end the directory.
#[test]
fn a_run_before_a_full_group_is_merged_while_loading() {
    let table = table();
    loaded(&table, 10, 1, (0, 2));
    loaded_by(&table, (11, 3), (2 * BATCH, 1, GROUP));
    table.begin(12, 5).unwrap();
    assert_eq!(table.begin_load(12, true).unwrap(), Some(GROUP));
    ended(&table, 5);
    assert_eq!(sizes(&table), [1024, 2048]);
    table.end_load(12);
}

/// Verifies: [DESIGN] (RULES.md D3854) a merge keeps what each snapshot
/// sees. A reader from before a deletion and an update committed after
/// the horizon, and a writer with an update not committed, each read the
/// rows they read before, scans run while the merge is made included. The
/// changes not committed before every snapshot stay in the tree over the
/// new groups. Once all commit and the horizon passes them, every row is
/// read in its newest state.
#[test]
fn a_merge_keeps_what_each_snapshot_sees() {
    let table = table();
    let ids = loaded(&table, 10, 1, (0, 8));
    let original = seen(&table, NO_TRANSACTION);
    table.begin(20, 3).unwrap();
    table.begin(21, 3).unwrap();
    table.delete(21, ids[0]).unwrap();
    table.update(21, ids[600], row(-600)).unwrap();
    table.validate(21, 4).unwrap();
    table.commit(21, 4);
    table.begin(22, 4).unwrap();
    table.update(22, ids[1000], row(-1000)).unwrap();
    let committed = seen(&table, NO_TRANSACTION);
    let own = seen(&table, 22);
    assert_ne!(committed, original);
    std::thread::scope(|s| {
        let reader = s.spawn(|| {
            for _ in 0_u32..8 {
                assert_eq!(seen(&table, 20), original, "a reader from before the changes");
            }
        });
        ended(&table, 3);
        reader.join().unwrap();
    });
    assert_eq!(sizes(&table), [2048, 2048]);
    assert_eq!(seen(&table, 20), original);
    assert_eq!(seen(&table, NO_TRANSACTION), committed);
    assert_eq!(seen(&table, 22), own);
    table.validate(22, 5).unwrap();
    table.commit(22, 5);
    table.commit(20, 5);
    ended(&table, 6);
    let newest = seen(&table, NO_TRANSACTION);
    assert_eq!(newest.len(), 8 * 512 - 1);
    assert!(newest.iter().any(|(id, r)| *id == ids[1000] && r.contains("-1000")));
    assert!(newest.iter().any(|(id, r)| *id == ids[600] && r.contains("-600")));
    assert!(newest.iter().all(|(id, _)| *id != ids[0]));
}

/// Verifies: [DESIGN] (RULES.md D3854) each group of a run is read by its
/// own chunks. The groups' integers are coded by dictionaries of their own
/// and their texts are alike within each, so the chunk of one group at a
/// place is never read for the chunk of the next at the same place. Every
/// row reads back as before, in groups placed in segments or on the
/// table's pages, and on pages sealed, whose chunks are read opened, not
/// where they lie. Regression test (R-TEST-7). A merge read each column
/// of its groups with the chunks held of the group before, so a sealed
/// table's merged groups took the first group's values for the rest.
#[test]
fn each_group_of_a_run_is_read_by_its_own_chunks() {
    let spread = |n: usize| {
        let (group, nth) = (i128::try_from(n.checked_div(BATCH).unwrap()).unwrap(), i128::try_from(n.checked_rem(4).unwrap()).unwrap());
        let value = group.checked_mul(1000).and_then(|g| g.checked_add(nth.checked_mul(100_000_000)?)).unwrap();
        vec![Value::Exact(Decimal::new(value, 0)), Value::Char(format!("group {group}").into())]
    };
    for table in [table(), sealed(), segmented().0] {
        table.begin(10, 1).unwrap();
        assert_eq!(table.begin_load(10, true).unwrap(), Some(GROUP));
        for b in 0..8_usize {
            let first = b.checked_mul(BATCH).unwrap();
            let rows: Vec<Row> = (first..first.checked_add(BATCH).unwrap()).map(spread).collect();
            table.insert_group(10, &rows, true).unwrap().unwrap();
        }
        table.validate(10, 2).unwrap();
        table.commit(10, 2);
        table.end_load(10);
        let before = seen(&table, NO_TRANSACTION);
        assert!(before.iter().any(|(_, r)| r.contains("group 7")));
        ended(&table, 3);
        assert_eq!(sizes(&table), [2048, 2048]);
        assert_eq!(seen(&table, NO_TRANSACTION), before);
    }
}
