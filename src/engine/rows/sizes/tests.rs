//! Unit tests of a row table's sizes (RULES.md D1165, D1342, R-TEST-1).
//! They check a sum near what a count holds, and a group's columns by
//! encoding with the table of symbols it holds of one.

use std::borrow::Cow;

use super::{Held, LENGTHS, add_column, add_table, within};
use crate::engine::columns::group::{Group, Pages, Seal};
use crate::engine::{MEMORY_POOL_BYTES, memory_file};
use crate::error::Result;
use crate::memory::MemoryBudget;
use crate::storage::{ColumnSizes, Row};
use crate::value::{DataType, Decimal, Spelled, Value};

/// Pages stored as they are given.
struct Plain;

impl Seal for Plain {
    fn seal(&self, _: u64, content: &[u8]) -> Result<Vec<u8>> {
        Ok(content.to_vec())
    }
    fn open<'a>(&self, _: u64, stored: &'a [u8]) -> Result<Cow<'a, [u8]>> {
        Ok(Cow::Borrowed(stored))
    }
}

/// Verifies: [DESIGN] RULES.md D1342, D1165, a column's bytes by
/// encoding. In a group whose texts are coded by its table of symbols, the
/// bytes shown of that encoding are its chunks' and the table's. The table
/// counts once a group, though many chunks are read by it. The bytes of
/// pages are the chunks' pages alone. A column that holds no table shows
/// its chunks' bytes. A table of no bytes adds nothing and makes no row.
/// One of a column with no chunk of the encoding yet is shown with none.
#[test]
fn a_groups_table_of_symbols_is_counted_once_with_its_chunks() {
    let (pool, file) = memory_file(&MemoryBudget::new(MEMORY_POOL_BYTES << 4_i32), "sizes").unwrap();
    let pages = Pages {
        pool: &pool,
        file,
        capacity: 1024,
        sealing: &Plain,
        compress: true,
        pax: false,
        imprints: false,
        kernels: &crate::kernels::Portable,
        base: 0,
        sink: None,
    };
    let types = [DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer }, DataType::varying(200)];
    let address = |n: u32| Value::Char(format!("https://www.example{}.org/catalog/item-{n}.html", n % 40).into());
    let rows: Vec<Row> = (0..1500_u32).map(|n| vec![Value::Exact(Decimal::new(i128::from(n), 0)), address(n)]).collect();
    let ids: Vec<u64> = (1..=1500).collect();
    let group = Group::write(&pages, &types, (&ids, &rows), (&[], &[], &[])).unwrap();
    let mut held = Held::new();
    for column in 0..2 {
        add_column(&mut held, (&group, column), (&pages, 4096)).unwrap();
    }
    let zones = group.zones(1).unwrap().unwrap();
    let chunks: usize = zones.iter().map(|z| pages.with_run(&z.run, |bytes| Ok(bytes.len())).unwrap()).sum();
    let table = group.table_bytes(1);
    assert!(zones.len() > 8 && table > 64, "many chunks, one table of {table} bytes");
    let shown = &held[&(1, Some("FSST"))];
    let counted = |n: usize| Some(u64::try_from(n).unwrap());
    assert_eq!((shown.chunks, shown.rows, shown.bytes), (counted(zones.len()), 1500, counted(chunks + table)));
    assert_eq!(shown.page_bytes, counted(zones.len() * 4096), "the header's pages are no column's");
    assert_eq!((group.table_bytes(0), held.len()), (0, 3), "numbers hold no table, each column is one encoding, and the text's lane");
    assert!(held.contains_key(&(1, Some(LENGTHS))), "the text's lengths lane shown apart (RULES.md D1319)");
    let before = held.clone();
    add_table(&mut held, 0, 0);
    assert_eq!(format!("{held:?}"), format!("{before:?}"), "a table of no bytes");
    add_table(&mut held, 7, 300);
    let alone: &ColumnSizes = &held[&(7, Some("FSST"))];
    assert_eq!((alone.chunks, alone.rows, alone.bytes, alone.page_bytes), (Some(0), 0, Some(300), Some(0)));
}

/// Verifies: [DESIGN] RULES.md D1165. A sum of bytes up to the largest a
/// `BIGINT` holds is kept, and one past it or overflowed is none.
#[test]
fn a_sum_past_a_count_is_none() {
    let largest = u64::try_from(i64::MAX).expect("a largest BIGINT is a u64");
    assert_eq!(within(Some(largest)), Some(largest));
    assert_eq!(within((largest - 10).checked_add(10)), Some(largest));
    assert_eq!(within(largest.checked_add(1)), None);
    assert_eq!(within(u64::MAX.checked_add(1)), None);
}
