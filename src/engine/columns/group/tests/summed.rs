//! Unit tests of the sums a group keeps of its chunks of exact numbers and
//! its summary of them (RULES.md D4020).

use super::*;
use crate::engine::columns::tests::records;
use crate::storage::lanes::Records;

/// A number of 38 digits, whose sums of two can pass what 128 bits hold.
const HUGE: DataType = DataType::Exact { precision: 38, scale: 0, spelled: Spelled::Numeric };
/// A decimal of two digits after its point.
const MONEY: DataType = DataType::Exact { precision: 9, scale: 2, spelled: Spelled::Numeric };
const KINDS: [DataType; 4] = [INTEGER, TEXT, MONEY, HUGE];
const ROWS: i128 = 3000;
/// `ROWS`, as a row's position.
const ALL_ROWS: u32 = 3000;
/// A value of `HUGE` that, added to itself, passes what 128 bits hold.
const PAST_HALF: i128 = 90_000_000_000_000_000_000_000_000_000_000_000_000;

/// Row `n`. It holds n, a text, n hundredths with every fifth null, and of
/// the huge column `PAST_HALF` at rows 10 to 12 and 2900, 1 else. So a
/// chunk holding two of those knows no sum, one holding one does, and the
/// column knows none.
fn summed_row(n: i128) -> Row {
    let money = if n % 5 == 0 { Value::Null } else { Value::Exact(Decimal::new(n, 2)) };
    let huge = if (10..=12).contains(&n) || n == 2900 { PAST_HALF } else { 1 };
    vec![int(n), Value::Char(format!("t{n}").into()), money, Value::Exact(Decimal::new(huge, 0))]
}

/// `sum` as its units and scale, to compare.
fn pair(sum: Option<Decimal>) -> Option<(i128, u32)> {
    sum.map(|d| (d.units, d.scale))
}

/// Of `zones`, those of rows holding a value not null, each with its sum.
fn sums(zones: &[Zone]) -> Vec<Option<(i128, u32)>> {
    zones.iter().filter(|z| z.nulls < z.run.rows).map(|z| pair(z.sum)).collect()
}

/// Of the exact values not null of column `c` of rows `from` to `to`,
/// whether there is any, and their units summed if 128 bits hold their sum.
fn units(c: usize, (from, to): (u32, u32)) -> (bool, Option<i128>) {
    let values: Vec<i128> =
        (from..to).filter_map(|n| if let Value::Exact(d) = &summed_row(i128::from(n))[c] { Some(d.units) } else { None }).collect();
    (!values.is_empty(), values.iter().try_fold(0_i128, |s, &v| s.checked_add(v)))
}

/// A group of `ROWS` rows of `summed_row`, of rows if `by_rows`, else of
/// their records, in the layout `pax` says.
fn group_of(pages: &Pages<'_, Plain>, by_rows: bool) -> Group {
    let all: Vec<Row> = (0..ROWS).map(summed_row).collect();
    let ids: Vec<RowId> = (1..=u64::try_from(ROWS).unwrap()).collect();
    if by_rows {
        return Group::write(pages, &KINDS, (&ids, &all), (&[], &[], &[])).unwrap();
    }
    let columns: Vec<Records> =
        KINDS.iter().enumerate().map(|(c, t)| records(t, &all.iter().map(|r| r[c].clone()).collect::<Vec<_>>())).collect();
    Group::write_records(pages, &KINDS, (&ids, &columns), (&[], &[], &[])).unwrap()
}

/// Verifies: [DESIGN] RULES.md D4020, a group's sums. Of rows and of
/// records alike, in the column layout and the hybrid, each chunk of
/// exact numbers keeps the sum of its values not null, at the column's
/// scale, and the summary sums them, the column's sum the scan's. A chunk
/// whose sum passes what 128 bits hold keeps none, and the column's sum is
/// then not known, though each other chunk knows its own. A column of
/// texts knows no sum.
#[test]
fn a_group_keeps_each_chunks_sum_and_its_summary_theirs() {
    let (pool, file) = file();
    for (by_rows, pax) in [(true, false), (false, false), (true, true), (false, true)] {
        let pages = Pages { pax, ..plain_pages(&pool, file, 1024) };
        let group = group_of(&pages, by_rows);
        let summary = Summary::of(&group, group.header[0]).unwrap();
        let why = format!("rows {by_rows}, pax {pax}");
        for (c, scale) in [(0_usize, 0_u32), (2, 2), (3, 0)] {
            for z in group.zones(c).unwrap().unwrap() {
                let (any, sum) = units(c, (z.run.first, z.run.first + z.run.rows));
                let expected = sum.filter(|_| any).map(|u| (u, scale));
                assert_eq!(pair(z.sum), expected, "{why}: column {c}, chunk from {}", z.run.first);
            }
        }
        assert_eq!(pair(summary.columns[0].sum), Some((units(0, (0, ALL_ROWS)).1.unwrap(), 0)), "{why}");
        assert_eq!(pair(summary.columns[2].sum), Some((units(2, (0, ALL_ROWS)).1.unwrap(), 2)), "{why}");
        assert!(sums(group.zones(1).unwrap().unwrap()).iter().all(Option::is_none) && summary.columns[1].sum.is_none(), "{why}");
        assert_eq!(units(3, (0, ALL_ROWS)), (true, None), "the huge column's sum passes 128 bits");
        assert_eq!(pair(summary.columns[3].sum), None, "{why}: past 128 bits");
        assert!(sums(group.zones(3).unwrap().unwrap()).iter().any(Option::is_none), "{why}: a chunk past 128 bits");
    }
}

/// Verifies: [DESIGN] RULES.md D4020, sums read back. A group's header
/// read back gives each chunk's sum as written, of every column or of the
/// columns asked for, the others passed over. A summary written as a
/// directory holds it reads back with its columns' sums, known or not. A
/// column every value of which is null has a sum of zero.
#[test]
fn sums_read_back_from_a_header_and_a_directory() {
    let (pool, file) = file();
    let pages = plain_pages(&pool, file, 1024);
    let group = group_of(&pages, true);
    let back = read(&pages, group.header[0], &KINDS, None).unwrap();
    for c in 0..KINDS.len() {
        assert_eq!(sums(back.zones(c).unwrap().unwrap()), sums(group.zones(c).unwrap().unwrap()), "column {c}");
    }
    let some = read(&pages, group.header[0], &KINDS, Some(&[2])).unwrap();
    assert!(some.zones(0).is_err());
    assert_eq!(sums(some.zones(2).unwrap().unwrap()), sums(group.zones(2).unwrap().unwrap()));
    let summary = Summary::of(&back, back.header[0]).unwrap();
    let mut bytes = Vec::new();
    put_summary(&mut bytes, &summary, &KINDS).unwrap();
    let held = read_summaries(&bytes, &KINDS).unwrap();
    let sums_of = |s: &Summary| s.columns.iter().map(|o| pair(o.sum)).collect::<Vec<_>>();
    assert_eq!(sums_of(&held[0]), sums_of(&Summary::of(&group, group.header[0]).unwrap()));
    let nulls: Vec<Row> = (0..10).map(|n| vec![int(n), Value::Null, Value::Null, Value::Null]).collect();
    let ids: Vec<RowId> = (1..=10).collect();
    let empty = Group::write(&pages, &KINDS, (&ids, &nulls), (&[], &[], &[])).unwrap();
    let of_nulls = Summary::of(&empty, empty.header[0]).unwrap();
    assert_eq!(pair(of_nulls.columns[2].sum), Some((0, 0)), "all null");
    assert!(sums(empty.zones(2).unwrap().unwrap()).is_empty(), "no chunk of a value");
}

/// Verifies: [DESIGN] RULES.md D4020, R-ERR-2, a header's sums damaged.
/// A sum of another format, or a column's sums not one for each of its
/// chunks, is refused with SQLCODE -916.
#[test]
fn a_header_whose_sums_are_damaged_is_refused() {
    let (pool, file) = file();
    let pages = plain_pages(&pool, file, 1024);
    let group = group_of(&pages, true);
    let bytes = header::encode(&group, &KINDS).unwrap();
    let read_back = |b: &[u8]| {
        let chain = put_chain(&pages, b, &mut Vec::new()).unwrap();
        read(&pages, chain[0], &KINDS, None).map(|_| ()).map_err(|e| e.code)
    };
    assert_eq!(read_back(&bytes), Ok(()));
    // The section is last. Its first column's place and count of chunks
    // follow its count of columns, then that column's first flag.
    let section = bytes.len() - summed_bytes(&group);
    let mut flag = bytes.clone();
    flag[section + 12] = 2;
    assert_eq!(read_back(&flag), Err(Code::Corrupt), "a sum of another format");
    let mut count = bytes.clone();
    count[section + 8] += 1;
    assert_eq!(read_back(&count), Err(Code::Corrupt), "a sum more than its chunks");
}

/// The bytes of the section of sums `group`'s header ends with.
fn summed_bytes(group: &Group) -> usize {
    let flag = |s: &Option<Decimal>| if s.is_some() { 21_usize } else { 1 };
    let columns = group.columns.iter().flatten().filter(|z| z.iter().any(|z| z.sum.is_some()));
    columns.fold(4_usize, |n, z| z.iter().fold(n.saturating_add(8), |n, z| n.saturating_add(flag(&z.sum))))
}
