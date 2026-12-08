use super::*;
use crate::value::{Decimal, Spelled};

fn int() -> DataType {
    DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric }
}

fn n(v: i128) -> Value {
    Value::Exact(Decimal::new(v, 0))
}

fn interval(low: &[u8], high: Option<&[u8]>) -> Interval {
    Interval { low: low.to_vec(), high: high.map(<[u8]>::to_vec) }
}

/// Verifies: [EXTENSION] RULES.md D3771. A row's key is its table's tag
/// big-endian, then its primary key's bytes, so keys of one table order
/// by their primary keys, negative before positive, and every key of a
/// table lies before every key of the next tag. A table with no primary
/// key has the tag alone as every row's key, and the tag is read back
/// from a key's head, none from a key shorter than a tag.
#[test]
fn a_rows_key_is_its_tag_then_its_primary_key_ordered_as_sql_compares() {
    let key = |tag, v| row_key(tag, &[n(v)], &[int()]).unwrap();
    assert!(key(7, -5) < key(7, 3));
    assert!(key(7, 3) < key(7, 40));
    assert!(key(7, i128::from(i32::MAX)) < key(8, -1_000_000));
    assert_eq!(row_key(9, &[], &[]).unwrap(), table_start(9));
    assert_eq!(tag_of(&key(7, 3)), Some(7));
    assert_eq!(tag_of(&[1, 2, 3]), None);
    let seven = table(7);
    assert!(seven.holds(&key(7, -5)) && seven.holds(&key(7, 40)));
    assert!(!seven.holds(&key(8, -5)) && !seven.holds(&key(6, 40)));
    assert_eq!(table(u64::MAX).high, None);
    assert!(row_key(7, &[n(1), n(2)], &[int()]).is_err());
}

/// Verifies: [EXTENSION] RULES.md D3771. An interval holds its least key
/// and not its end, one with no end holds every key from its least, the
/// meet of two is what both hold and empty when they part, and two
/// overlap only when they hold a key both hold, touching ends apart.
#[test]
fn an_interval_holds_from_its_least_key_up_to_its_end_alone() {
    let ab = interval(b"a", Some(b"b"));
    assert!(ab.holds(b"a") && ab.holds(b"azz") && !ab.holds(b"b"));
    assert!(Interval::every().holds(b"") && Interval::every().holds(b"\xff\xff"));
    assert_eq!(ab.meet(&interval(b"ab", None)), interval(b"ab", Some(b"b")));
    assert_eq!(interval(b"c", None).meet(&interval(b"a", Some(b"d"))), interval(b"c", Some(b"d")));
    assert_eq!(Interval::every().meet(&Interval::every()), Interval::every());
    assert!(ab.meet(&interval(b"c", None)).is_empty());
    assert!(!ab.overlaps(&interval(b"b", Some(b"c"))));
    assert!(ab.overlaps(&interval(b"", Some(b"a\x00"))));
    assert!(interval(b"b", Some(b"b")).is_empty());
    assert!(ab.ends_before(Some(b"c")) && !ab.ends_before(Some(b"b")) && ab.ends_before(None));
    assert!(!interval(b"a", None).ends_before(None) && !interval(b"a", None).ends_before(Some(b"z")));
}
