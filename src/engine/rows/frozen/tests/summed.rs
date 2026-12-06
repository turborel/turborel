//! Unit tests of the sums a table that holds groups gives of the groups
//! it gives whole (`frozen/summarized.rs`, RULES.md D4020).

use super::*;
use crate::storage::Piece;
use crate::txn::TxId;

/// A number of 38 digits, whose sums of two can pass what 128 bits hold.
const HUGE: DataType = DataType::Exact { precision: 38, scale: 0, spelled: Spelled::Numeric };
/// A value of `HUGE` that, added to itself, passes what 128 bits hold.
const PAST_HALF: i128 = 90_000_000_000_000_000_000_000_000_000_000_000_000;

/// Of `table`'s pieces for `tx` of the columns `asked`, the sums of the
/// first column asked for of each piece given whole, and the rows given by
/// batch.
fn sums(table: &Arc<RowTable>, tx: TxId, asked: &[usize]) -> (Vec<Option<(i128, u32)>>, usize) {
    let (mut sums, mut batched) = (Vec::new(), 0_usize);
    for piece in Arc::clone(table).summarized(tx, asked).unwrap() {
        match piece.unwrap() {
            Piece::Whole { columns, .. } => sums.push(columns[0].sum.map(|d| (d.units, d.scale))),
            Piece::Batch(batch) => batched = batched.checked_add(batch.rows).unwrap(),
        }
    }
    (sums, batched)
}

/// The sum of `from..to`.
fn sum_of(from: i128, to: i128) -> (i128, u32) {
    ((from..to).sum(), 0)
}

/// Verifies: [DESIGN] RULES.md D4020, D1181, sums of groups given whole.
/// Each group the tree has no entry over is given with its column's sum,
/// that of its rows. One a deletion shadows is read by batch, so its sum
/// is not given. A column of texts asked for beside it gives no sum, and
/// leaves every group whole.
#[test]
fn a_group_given_whole_gives_its_columns_sum() {
    let (_, files) = files();
    let (table, ids) = table(&files, 0, 5000);
    ended(&table, 1);
    assert_eq!(sums(&table, NO_TRANSACTION, &[0]), (vec![Some(sum_of(0, 2048)), Some(sum_of(2048, 4096))], 904));
    assert_eq!(sums(&table, NO_TRANSACTION, &[1, 0]), (vec![None, None], 904), "of texts, none");
    changed(&table, (&[], &[ids[3]]), 10);
    assert_eq!(sums(&table, NO_TRANSACTION, &[0]), (vec![Some(sum_of(2048, 4096))], 2047 + 904), "the first shadowed");
}

/// Verifies: [DESIGN] RULES.md D4020, a group whose sum passes 128 bits.
/// A group that does not know the sum of a column of exact numbers asked
/// for is read by batch, as a shadowed one is, and the others are given
/// whole with their sums. Asked for none of its exact columns, it is given
/// whole.
#[test]
fn a_group_whose_sum_is_not_known_is_read_by_batch() {
    let (_, files) = files();
    let types = [HUGE, DataType::varying(20)];
    let table = Arc::new(RowTable::create(&files, &types, options(0)).unwrap());
    for n in 0..5000_i128 {
        let huge = if n < 2 { PAST_HALF } else { 1 };
        table.insert(NO_TRANSACTION, vec![Value::Exact(Decimal::new(huge, 0)), Value::Char(format!("v{n}").into())]).unwrap();
    }
    ended(&table, 1);
    assert_eq!(sums(&table, NO_TRANSACTION, &[0]), (vec![Some((2048, 0))], 2048 + 904));
    assert_eq!(sums(&table, NO_TRANSACTION, &[1]), (vec![None, None], 904), "the texts alone");
}
