//! Unit tests of a partition's groups merged a sub-part at a time
//! (RULES.md D1326).

use super::super::super::hash_values;
use super::super::tests::{calls, exact};
use super::*;
use crate::exec::table::{Key, Seed};
use crate::storage::Row;
use crate::value::codec::put_value;

/// A morsel's table of the keys (n mod 3, n) of `numbers`, each a group
/// of one row, its first row numbered from `first`.
fn morsel(numbers: impl Iterator<Item = i128>, first: u64) -> GroupTable {
    let mut table = GroupTable::new(2, &calls(), &Seed::fixed(0x5EED), usize::MAX);
    for (n, k) in (first..).zip(numbers) {
        let key = vec![exact(k % 3), exact(k)];
        let g = table.found_or_made(hash_values(table.seed(), &key), Key::Values(&key), n);
        let (rows, mut value) = (1_i128.to_le_bytes().to_vec(), Vec::new());
        put_value(&mut value, &exact(k));
        table.merge_written(g, (n, &[rows, value.clone(), value.clone(), value])).unwrap();
    }
    table
}

/// The groups of `table`, finished, each with its first row's number,
/// its row as it is shown.
fn rows(table: &GroupTable) -> Vec<(u64, String)> {
    table.finished().unwrap().into_iter().map(|(first, row): (u64, Row)| (first, format!("{row:?}"))).collect()
}

/// Verifies: [DESIGN] RULES.md D1326, D1113 the groups of a partition
/// that the values of a lane split groups by, merged a sub-part at a
/// time of 2, 4 and 8, each sub-part of the morsels' partition and of a
/// table of the waves before frozen whole, are the partition's groups:
/// every key in one sub-part alone, its first row the earliest and its
/// states merged, and each sub-part holding some. Of no bits, one
/// sub-part, the whole partition.
///
/// Decision: a group merged where its hash names the sub-part. Named:
/// merged. Not named: not merged (the sub-part alone differs).
#[test]
fn a_partitions_sub_parts_hold_its_groups_each_once() {
    let early = morsel(0..1200, 0).made(8, &[0]).unwrap();
    let late = morsel((600..1800).rev(), 10_000).made(8, &[0]).unwrap();
    let before = morsel(1500..2100, 20_000).frozen().unwrap();
    let p = (0..8).max_by_key(|&p| early.groups_of(p)).unwrap();
    let mut whole = GroupTable::new(2, &calls(), &Seed::fixed(0x5EED), usize::MAX);
    whole.absorb_whole(&before).unwrap();
    whole.absorb(&early, p).unwrap();
    whole.absorb(&late, p).unwrap();
    let mut expected = rows(&whole);
    expected.sort_by_key(|(first, _)| *first);
    let kept = expected.len();
    assert!(kept > 300 && kept < 2100, "a partition of a value of the lane and of the frozen table's: {kept}");
    for bits in [0, 1, 2, 3] {
        let mut parts = Vec::new();
        for sub in 0..1_usize << bits {
            let mut table = GroupTable::new(2, &calls(), &Seed::fixed(0x5EED), usize::MAX);
            table.absorb_sub(&before, None, (sub, bits)).unwrap();
            table.absorb_sub(&early, Some(p), (sub, bits)).unwrap();
            table.absorb_sub(&late, Some(p), (sub, bits)).unwrap();
            assert!(table.len() > 0, "sub-part {sub} of {bits} bits holds some");
            parts.extend(rows(&table));
        }
        parts.sort_by_key(|(first, _)| *first);
        assert_eq!(parts, expected, "{bits} bits");
    }
    assert_eq!(before.groups(), 600);
}
