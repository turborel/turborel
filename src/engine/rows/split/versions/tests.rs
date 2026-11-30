//! Unit tests of a row table's versions split for a parallel fill.

use std::sync::Arc;

use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::Pager;
use crate::engine::rows::options::{Columns, LoadTo, Places};
use crate::engine::rows::{RowTable, TableFiles, TableOptions};
use crate::hash::crc::{CRC32_ISCSI, Crc};
use crate::log::MemoryLog;
use crate::storage::{Row, RowId, TableStorage};
use crate::txn::{NO_TRANSACTION, Timestamp};
use crate::value::{DataType, Decimal, Spelled, Value};

const TYPES: [DataType; 2] = [DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }, DataType::varying(20)];

fn row(n: i128) -> Row {
    vec![Value::Exact(Decimal::new(n, 0)), Value::Char(format!("v{n}").into())]
}

/// The tables' files, in a pager file in memory.
fn files() -> TableFiles {
    let fs = MemoryFileSystem::new();
    let pager = Arc::new(
        Pager::create(&fs, std::path::Path::new("/rows"), Arc::new(Crc::new(CRC32_ISCSI).unwrap()), Pipeline::none(), 4096).unwrap(),
    );
    let pool = Arc::new(BufferPool::new(256, Box::new(Clock::new(256))).unwrap());
    let file = pool.add_pager(pager);
    TableFiles::new(pool, file, Arc::new(MemoryLog::new()))
}

/// Of the column store, in groups of 2048 frozen at once, if `frozen`; else
/// of the row store.
fn options(frozen: bool) -> TableOptions {
    let columns = Columns {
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
    };
    TableOptions { columns: frozen.then_some(columns), ..TableOptions::default() }
}

/// A table of 5000 rows, frozen if `frozen`, of which rows 100 to 199 are
/// updated at 2 and rows 4000 to 4099 deleted at 3. It is collected up to
/// 2 alone, so the versions the deletes left await collection.
fn changed(frozen: bool) -> Arc<RowTable> {
    let table = Arc::new(RowTable::create(&files(), &TYPES, options(frozen)).unwrap());
    let ids: Vec<RowId> = (0..5000).map(|n| table.insert(NO_TRANSACTION, row(n)).unwrap()).collect();
    table.gc(1, &mut |_, _, _| true).unwrap();
    while table.maintain(1, true).unwrap() {}
    table.begin(2, 1).unwrap();
    for &id in ids.iter().skip(100).take(100) {
        table.update(2, id, row(-1)).unwrap();
    }
    table.validate(2, 2).unwrap();
    table.commit(2, 2);
    table.begin(3, 2).unwrap();
    for &id in ids.iter().skip(4000).take(100) {
        table.delete(3, id).unwrap();
    }
    table.validate(3, 3).unwrap();
    table.commit(3, 3);
    // Collected up to 2, so the deleted rows' versions await collection.
    table.gc(2, &mut |_, _, _| true).unwrap();
    table
}

/// `rows`, as text, sorted.
fn sorted(rows: impl Iterator<Item = crate::error::Result<(RowId, Row)>>) -> Vec<String> {
    let mut found: Vec<String> =
        rows.map(|r| r.map(|(id, row)| format!("{id} {} {}", row[0], row[1]))).collect::<crate::error::Result<_>>().unwrap();
    found.sort();
    found
}

/// Verifies: [DESIGN] RULES.md D1520. A row table's versions split into
/// morsels of about 1000 rows are those its serial read gives, each once,
/// of the row store and of the column store with frozen groups, as of a
/// horizon that keeps old versions and as of the snapshot alone. The first
/// morsel holds the versions awaiting collection, and the split has more
/// morsels than one.
#[test]
fn split_versions_are_the_serial_versions() {
    for frozen in [false, true] {
        let table = changed(frozen);
        for (horizon, as_of) in [(1, Timestamp::MAX), (3, 3), (0, 2)] {
            let serial = sorted(Arc::clone(&table).versions(horizon, as_of, &[0, 1]));
            let split = Arc::clone(&table).split_versions(horizon, as_of, &[0, 1], 1000).unwrap();
            assert!(split.morsels() > 2, "frozen {frozen}: {} morsels", split.morsels());
            let parts = sorted((0..split.morsels()).flat_map(|n| split.morsel(n)));
            assert_eq!(parts, serial, "frozen {frozen}, horizon {horizon}, as of {as_of}");
            assert!(split.morsel(split.morsels()).next().is_none(), "none past the last");
        }
    }
}
