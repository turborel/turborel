//! Keys many rows share (RULES.md D2752). A look up of one row's entry
//! compares as many entries however many rows share its key, and a crash
//! amid writes of one key leaves the index as a new build of it.

use super::*;
use crate::index::VISITED;

/// The entries compared on this thread while `f` runs.
fn compared(f: impl FnOnce()) -> u64 {
    VISITED.with(|v| v.set(0));
    f();
    VISITED.with(std::cell::Cell::get)
}

/// The entries `holds` and then `remove` compare for the last row of a
/// key `rows` rows share, beside 2,000 keys of one row each.
fn compared_for(rows: u64) -> (u64, u64) {
    let index: Arc<dyn Index> = Arc::from(RTreeMethod::in_memory().create(&columns(2)).unwrap());
    for n in 0_u32..2_000 {
        index.insert(key(&[f64::from(n.rem_euclid(97)), f64::from(n.div_euclid(97)) + 500.0_f64]), u64::from(n)).unwrap();
    }
    let shared = key(&[3.0_f64, 4.0_f64]);
    for row in 0..rows {
        index.insert(shared.clone(), 10_000_u64.saturating_add(row)).unwrap();
    }
    // The last row, which a key of either count holds in its overflow tree.
    let row = 9_999_u64.saturating_add(rows);
    let held = compared(|| assert!(index.holds(&shared, row).unwrap()));
    let removed = compared(|| index.remove(&shared, row).unwrap());
    assert!(!index.holds(&shared, row).unwrap());
    (held, removed)
}

/// Verifies: [DESIGN] D2752, D1497. A look up of one row's entry and its
/// remove compare as many entries of a key 4,000 rows share as of one 40
/// share, at most twice as many. Regression test (R-TEST-7). They read
/// the key's entries until the row's, so mending after a crash and a
/// remove of a duplicated rectangle took as long as the rows that share
/// it.
#[test]
fn a_look_up_and_a_remove_compare_as_many_however_many_rows_share_a_key() {
    let (few_held, few_removed) = compared_for(40);
    let (many_held, many_removed) = compared_for(4_000);
    assert!(few_held > 0 && few_removed > 0, "the look up and the remove are counted");
    assert!(many_held <= few_held.saturating_mul(2), "{many_held} entries compared over 4000 rows, {few_held} over 40");
    assert!(many_removed <= few_removed.saturating_mul(2), "{many_removed} entries compared over 4000 rows, {few_removed} over 40");
}

/// Verifies: [DESIGN] D2752, D85. A geometry key's entry is its keyed
/// envelope, compared to the bit. A geometry of the same envelope is the
/// same key, as `insert` and `remove` take it, one of an envelope apart by
/// one unit in the last place is not held, and a null key holds nothing.
#[test]
fn a_geometry_look_up_compares_the_exact_envelope() {
    use crate::geometry::{Geometry, data_type_with_srid};
    let shape = |text: &str| Key(vec![Geometry::from_wkt(text, 0).unwrap().to_value()]);
    let index: Arc<dyn Index> = Arc::from(RTreeMethod::in_memory().create(&[data_type_with_srid(0).unwrap()]).unwrap());
    for row in 0..200 {
        index.insert(shape("LINESTRING (0 0, 4 4)"), row).unwrap();
    }
    assert!(index.holds(&shape("LINESTRING (0 4, 4 0)"), 150).unwrap(), "one envelope, one key");
    let apart = format!("LINESTRING (0 0, 4 {})", f64::from_bits(4.0_f64.to_bits().saturating_add(1)));
    assert!(!index.holds(&shape(&apart), 150).unwrap());
    assert!(!index.holds(&Key(vec![Value::Null]), 150).unwrap());
    assert_eq!(index.rows(&shape("LINESTRING (0 0, 4 4)")).unwrap().len(), 200);
}
