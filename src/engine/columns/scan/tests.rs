//! Unit tests of columns of distinct types read as their source types'
//! columns are (`scan.rs`).

use super::*;
use crate::engine::columns::fixture::{INTEGER, file, plain_pages};
use crate::engine::columns::prepared::Prepared;
use crate::value::datetime::Datetime;
use crate::value::{Decimal, Spelled};

const DOUBLE: DataType = DataType::Approximate { precision: 53, spelled: Spelled::DoublePrecision };
const ROWS: u32 = 3000;

/// A distinct type of each of a key, a price, a day and a count.
fn types() -> [DataType; 4] {
    let of = |name: &str, source: DataType| DataType::distinct("s", name, source);
    [INTEGER, of("price", DOUBLE), of("day", DataType::Date), of("count", INTEGER)]
}

/// Row `n`, every eleventh value but the key null.
fn row(n: u32) -> Row {
    let null = |v: Value| if n % 11 == 4 { Value::Null } else { v };
    let day = Datetime {
        moment: Moment::Date,
        utc: i64::from(n % 400).checked_mul(86_400_000_000).unwrap(),
        zone: 0,
        zoned: false,
        precision: 0,
    };
    vec![
        Value::Exact(Decimal::new(i128::from(n), 0)),
        null(Value::Approx(f64::from(n.wrapping_mul(37) % 10_000) / 100.0)),
        null(Value::Datetime(day)),
        null(Value::Exact(Decimal::new(i128::from(n % 97), 0))),
    ]
}

/// Verifies: [DESIGN] RULES.md D354, D1287, a distinct type's column read
/// a run at a time. A column of a distinct type of DOUBLE PRECISION reads
/// as approximate numbers, of DATE as datetimes and of INTEGER as
/// integers, as its source type's column would. Each run's values equal
/// the rows written, nulls among them. A regression test, as such columns
/// were read as values before.
#[test]
fn a_distinct_types_column_reads_as_its_source_types_column() {
    let (pool, file) = file();
    let pages = plain_pages(&pool, file, 4096);
    let types = types();
    let ids: Vec<u64> = (1..=u64::from(ROWS)).collect();
    let all: Vec<Row> = (0..ROWS).map(row).collect();
    let group = Group::write(&pages, &types, (&ids, &all), (&[], &[], &[])).unwrap();
    let mut prepared = Prepared::default();
    for (from, to) in [(0, ROWS), (17, 1500), (2900, ROWS)] {
        for (c, t) in types.iter().enumerate().skip(1) {
            let column = column_of_run(&group, (&pages, &mut prepared), (c, t), (from, to)).unwrap();
            let fast = matches!((c, &column), (1, Column::Floats(_)) | (2, Column::Datetimes(_)) | (3, Column::Ints(_)));
            assert!(fast, "column {c} of {from}..{to} read as its source type's");
            let wanted: Vec<String> =
                all[usize::try_from(from).unwrap()..usize::try_from(to).unwrap()].iter().map(|r| r[c].to_string()).collect();
            let read: Vec<String> = column.values().iter().map(ToString::to_string).collect();
            assert_eq!(read, wanted, "column {c} of {from}..{to}");
        }
    }
}
