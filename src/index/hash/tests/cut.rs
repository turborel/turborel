//! Unit tests of a hash index cut into parts (RULES.md D297, D1508,
//! D1572). The parts of a probe of every entry, of a key and of a
//! comparison checked against every entry hold what its search finds,
//! each entry once, and a copy of the index shaped otherwise, cut where it
//! was cut, holds the same entries part by part. Boundaries and refusals
//! are as `Index::ranges_at` says.

use super::*;
use crate::index::cut_check::{alike, covering};
use crate::index::{ColumnComparison, Predicate};

/// The key type, an INTEGER.
const INTEGER: DataType = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Integer };

/// The key of `n`.
fn key(n: i128) -> Key {
    Key(vec![exact(n, 0)])
}

/// An index of `method` holding, for each row of `rows`, the key `of` it
/// gives, inserted in their order.
fn filled(method: &HashMethod, rows: impl Iterator<Item = RowId>, of: impl Fn(RowId) -> i128) -> Arc<dyn Index> {
    let index = Arc::<dyn Index>::from(method.create(&[INTEGER]).unwrap());
    for row in rows {
        index.insert(key(of(row)), row).unwrap();
    }
    index
}

/// The buckets a probe of every entry of `index` reads, its table's.
fn buckets(index: &Arc<dyn Index>) -> f64 {
    index.probe_pages(&Probe::All).unwrap()
}

/// The key of row `row`, one of 997, and 7 for every row past 20,000.
fn spread_key(row: RowId) -> i128 {
    if row >= 20_000 { 7 } else { i128::from(row % 997) }
}

/// Verifies: [DESIGN] RULES.md D297, D1508, D1572. A probe of every entry,
/// and a comparison of another type checked against every entry, are cut
/// at runs of buckets into parts holding what the search finds, each
/// entry once. A copy holding the same entries, written in the other order
/// and grown past them and shrunk back, so of more buckets, cut where the
/// first was cut, holds the same entries part by part. A key of many rows
/// is cut at its rows, likewise on either copy.
#[test]
fn every_entry_and_a_key_are_cut_alike_on_copies_of_other_shapes() {
    let method = HashMethod::in_memory();
    let rows = 0..25_000_u64;
    let first = filled(&method, rows.clone(), spread_key);
    let other = filled(&method, rows.rev(), spread_key);
    // Keys of their own, so the table splits as they fill it, and merges
    // back as they go only while it is a quarter full (`engine/hash.rs`).
    for row in 100_000..200_000_u64 {
        other.insert(key(-i128::from(row)), row).unwrap();
    }
    for row in 100_000..200_000_u64 {
        other.remove(&key(-i128::from(row)), row).unwrap();
    }
    assert!(buckets(&other) > buckets(&first), "the copy keeps more buckets: {} and {}", buckets(&other), buckets(&first));
    let checked = Probe::Compare { op: CompOp::Eq, value: Value::Approx(7.0) };
    for probe in [Probe::All, Probe::Columns(vec![ColumnComparison { column: 0, op: CompOp::Gt, value: exact(100, 0) }])] {
        assert!(alike(&first, &other, &probe, 16) > 8, "{probe:?} in many parts");
    }
    assert!(alike(&first, &other, &eq(exact(7, 0)), 8) > 4, "a key of 5,000 rows in parts");
    assert!(alike(&first, &other, &checked, 8) > 1, "a comparison of another type's anchor");
    let (_, parts) = covering(&first, &eq(exact(7, 0)), 8);
    let largest = parts.iter().map(Vec::len).max().unwrap();
    assert!(largest <= 1_250, "a key's parts near even, of 625 rows each: {largest}");
}

/// Verifies: [DESIGN] RULES.md D1572. An empty index, a probe of one
/// part, a key no entry has and a comparison with NULL are each one part
/// of what the search finds. Cuts that do not ascend, or are not a hash
/// index's, cut nothing, nor is a function's call cut.
#[test]
fn small_or_empty_finds_are_one_part_and_bad_cuts_or_calls_cut_nothing() {
    let method = HashMethod::in_memory();
    let empty = Arc::<dyn Index>::from(method.create(&[INTEGER]).unwrap());
    assert_eq!(covering(&empty, &Probe::All, 8).1, vec![Vec::new()], "an empty index, one empty part");
    let index = filled(&method, 0..3_000, |row| i128::from(row % 3));
    let (whole, one_part) = covering(&index, &Probe::All, 1);
    assert!(whole.is_empty() && one_part.len() == 1, "most 1, one part");
    for probe in [eq(exact(5, 0)), eq(Value::Null)] {
        let (cuts, parts) = covering(&index, &probe, 8);
        assert!(cuts.is_empty() && parts == vec![Vec::new()], "{probe:?}: nothing to cut");
    }
    let one = filled(&method, 0..1, |_| 1);
    assert_eq!(covering(&one, &eq(exact(1, 0)), 8).1.concat().len(), 1, "a key of one row");
    let (high, low) = ([[0_u8; 8], [9; 8]].concat(), [[0_u8; 8], [1; 8]].concat());
    assert!(Arc::clone(&index).ranges_at(&Probe::All, &[high.clone(), low]).is_none(), "descending");
    assert!(Arc::clone(&index).ranges_at(&Probe::All, &[high.clone(), high]).is_none(), "a cut twice");
    assert!(Arc::clone(&index).ranges_at(&Probe::All, &[vec![1_u8; 3]]).is_none(), "not a cut");
    let call = Probe::Predicate {
        predicate: Box::new(Predicate {
            function: crate::functions::Registry::with_set_functions().scalar("UPPER").unwrap(),
            column: 0,
            argument: Some(0),
        }),
        value: Value::Null,
    };
    assert!(index.cuts(&call, 8).is_none() && Arc::clone(&index).ranges_at(&call, &[]).is_none(), "a call is not cut");
}

/// Verifies: [DESIGN] RULES.md D1570, D1572. A populated hash index cuts a
/// probe of each kind exactly when its method says before the read that it
/// does, every kind but a function's call.
#[test]
fn a_hash_index_cuts_each_kind_of_probe_as_its_method_says() {
    let index = filled(&HashMethod::in_memory(), 0..3_000, |row| i128::from(row % 50));
    let probes = crate::index::cut_check::every_kind(&exact(7, 0), vec![crate::index::cut_check::any_call()]);
    let cut = crate::index::cut_check::agrees(&index, HASH_METHOD, &probes);
    assert_eq!(cut, probes.len() - 1, "all but the call");
}
