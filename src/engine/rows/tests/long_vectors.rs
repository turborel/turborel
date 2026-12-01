//! Unit tests of long vectors in the row store (RULES.md D1608). The bound
//! on a column kept in place is half the room of a row on the smallest
//! page, and a long vector's page goes with its row.

use std::sync::Arc;

use crate::disk::buffer::{BufferPool, Clock};
use crate::disk::encoding::Pipeline;
use crate::disk::memory::MemoryFileSystem;
use crate::disk::pager::{MIN_PAGE_SIZE, Pager};
use crate::engine::record::IN_PLACE_MOST;
use crate::engine::rows::{NO_TRANSACTION, RowTable, TableFiles, TableOptions};
use crate::hash::xxhash::Xxh3Hash;
use crate::log::MemoryLog;
use crate::storage::{Row, TableStorage};
use crate::value::{DataType, Value};
use crate::vector::{Element, Layout, Shape, Vector, typed};

/// A pool of one file of the smallest pages under the default checksum,
/// XXH3-64, and no encodings, and that file's pager.
fn smallest() -> (TableFiles, Arc<Pager>) {
    of_pages(MIN_PAGE_SIZE)
}

/// A pool of one file of pages of `size` bytes under the default
/// checksum and no encodings, and that file's pager.
fn of_pages(size: u32) -> (TableFiles, Arc<Pager>) {
    let pager = Arc::new(
        Pager::create(&MemoryFileSystem::new(), std::path::Path::new("/rows"), Arc::new(Xxh3Hash), Pipeline::none(), size).unwrap(),
    );
    let pool = Arc::new(BufferPool::new(64, Box::new(Clock::new(64))).unwrap());
    let file = pool.add_pager(Arc::clone(&pager));
    (TableFiles::new(pool, file, Arc::new(MemoryLog::new())), pager)
}

/// VECTOR(`dims`, FLOAT32), dense.
fn floats(dims: u32) -> DataType {
    typed(Shape { dims: Some(dims), element: Some(Element::Float32), layout: Some(Layout::Dense) }).unwrap()
}

/// A vector of `dims` whole numbers from `first` on.
fn vector(dims: u32, first: u32) -> Value {
    Vector::dense(Element::Float32, (first..).take(usize::try_from(dims).unwrap()).map(f64::from).collect()).unwrap().value().unwrap()
}

/// The pages of `pager` in use.
fn used(files: &TableFiles, pager: &Pager) -> u64 {
    files.pool.flush().unwrap();
    pager.page_count().checked_sub(pager.free_pages()).unwrap()
}

/// `row` as text.
fn shown(row: &Row) -> Vec<String> {
    row.iter().map(|v| format!("{v:?}")).collect()
}

/// Verifies: [DESIGN] RULES.md D1608. On the smallest page, under the
/// default checksum and no encodings, the most a row's record may take is
/// twice `IN_PLACE_MOST`, the bound the record's layout derives from it.
/// There a row of a vector at the bound in place, and of twenty-nine long
/// texts, as many as the other half holds, out of line, is kept, and reads
/// back as written.
#[test]
fn the_bound_in_place_is_half_a_row_on_the_smallest_page_d1608() {
    let (files, _) = smallest();
    let mut types = vec![floats(117)];
    types.extend((0..29_u32).map(|_| DataType::varying(500)));
    let table = RowTable::create(&files, &types, TableOptions::default()).unwrap();
    assert_eq!(table.spill.most, 2 * IN_PLACE_MOST);
    let mut row = vec![vector(117, 1)];
    row.extend((0..29_u32).map(|n| Value::Char(format!("{n:>500}").into())));
    let id = table.insert(NO_TRANSACTION, row.clone()).unwrap();
    assert_eq!(shown(&table.get(NO_TRANSACTION, id).unwrap().unwrap()), shown(&row));
}

/// Verifies: [DESIGN] RULES.md D31, D1608. A row of VECTOR(768, FLOAT32)
/// on the smallest page keeps its vector on a page of its own. It reads
/// back as written, the vector updated reads back new, and a scan of the
/// key alone reads no vector's page. The row deleted, the pages its
/// vectors took are freed.
///
/// Regression (RULES.md R-TEST-7). The vector was placed in the record's
/// fixed part, so the row was refused with SQLCODE -900.
#[test]
fn a_long_vector_is_kept_and_freed_with_its_row_d1608() {
    let (files, pager) = smallest();
    let integer = DataType::Exact { precision: 9, scale: 0, spelled: crate::value::Spelled::Integer };
    let table = Arc::new(RowTable::create(&files, &[integer, floats(768)], TableOptions::default()).unwrap());
    let before = used(&files, &pager);
    let row = vec![Value::Exact(crate::value::Decimal::new(1, 0)), vector(768, 0)];
    let id = table.insert(NO_TRANSACTION, row.clone()).unwrap();
    let with_one = used(&files, &pager);
    assert!(with_one > before, "the vector takes pages of its own");
    assert_eq!(shown(&table.get(NO_TRANSACTION, id).unwrap().unwrap()), shown(&row));
    let misses = files.pool.counts().misses;
    let keys = Arc::clone(&table).scan(NO_TRANSACTION, &[0]).collect::<crate::error::Result<Vec<_>>>().unwrap().len();
    assert_eq!((keys, files.pool.counts().misses), (1, misses), "a scan of the key reads no vector's page");
    let changed = vec![Value::Exact(crate::value::Decimal::new(1, 0)), vector(768, 5)];
    table.update(NO_TRANSACTION, id, changed.clone()).unwrap();
    assert_eq!(shown(&table.get(NO_TRANSACTION, id).unwrap().unwrap()), shown(&changed));
    table.delete(NO_TRANSACTION, id).unwrap();
    assert!(used(&files, &pager) <= before, "the vectors' pages are freed: {} of {before}", used(&files, &pager));
}

/// Verifies: [EXTENSION] vector_standard §4.3 R4.3, RULES.md D1608. In
/// pages of 32 KiB a row of VECTOR(1536, FLOAT32) stays in its leaf, as its
/// vector is under the threshold and the row fits, so it takes no page of
/// its own; in pages of 8 KiB it goes out of line.
#[test]
fn a_vector_stays_in_its_row_where_the_page_allows_d1608() {
    for (size, own_pages) in [(32 * 1024, false), (8 * 1024, true)] {
        let (files, pager) = of_pages(size);
        let table = RowTable::create(&files, &[floats(1536)], TableOptions::default()).unwrap();
        let before = used(&files, &pager);
        let row = vec![vector(1536, 3)];
        let id = table.insert(NO_TRANSACTION, row.clone()).unwrap();
        assert_eq!(used(&files, &pager) > before, own_pages, "pages of {size}");
        assert_eq!(shown(&table.get(NO_TRANSACTION, id).unwrap().unwrap()), shown(&row));
    }
}
