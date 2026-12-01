//! Unit tests of an R-tree index cut into stripes (RULES.md D297, D1508,
//! D1573). The stripes of every entry, of a comparison's window and of a
//! spatial call hold what its search finds, each entry once, and a copy
//! written in another order, so split otherwise, cut where the first was
//! cut, holds the same entries stripe by stripe. Boundaries and refusals
//! are as `Index::ranges_at` says.

use super::*;
use crate::functions::ScalarRef;
use crate::geometry::{Geometry, GeometryFunction, data_type_with_srid};
use crate::index::cut_check::{alike, covering};
use crate::spatial::window;

/// A number from `state`, a step of a xorshift generator, so the run is
/// the same each time.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13_u32;
    *state ^= *state >> 7_u32;
    *state ^= *state << 17_u32;
    *state
}

/// `count` points, each its row and coordinates under 1,000.
fn points(count: u64) -> Vec<(RowId, [f64; 2])> {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut coordinate = || f64::from(u32::try_from(next(&mut state) % 100_000).unwrap()) / 100.0_f64;
    (0..count).map(|row| (row, [coordinate(), coordinate()])).collect()
}

/// An index of `width` columns holding `entries` inserted in their order.
fn numeric(width: usize, entries: &[(RowId, Key)]) -> Arc<dyn Index> {
    let index: Arc<dyn Index> = Arc::from(RTreeMethod::in_memory().create(&columns(width)).unwrap());
    for (row, at) in entries {
        index.insert(at.clone(), *row).unwrap();
    }
    index
}

/// The first copy, its entries in their order, and the second, in the
/// other order, past rows written and taken out again, so split otherwise.
fn copies(width: usize, entries: &[(RowId, Key)]) -> (Arc<dyn Index>, Arc<dyn Index>) {
    let first = numeric(width, entries);
    let mut reversed = entries.to_vec();
    reversed.reverse();
    let other = numeric(width, &reversed);
    for (row, at) in entries.iter().take(500) {
        other.insert(at.clone(), row.saturating_add(1_000_000)).unwrap();
    }
    for (row, at) in entries.iter().take(500) {
        other.remove(at, row.saturating_add(1_000_000)).unwrap();
    }
    (first, other)
}

fn intersects(value: Value) -> Probe {
    Probe::Predicate {
        predicate: Box::new(Predicate { function: ScalarRef(Arc::new(GeometryFunction::Intersects)), column: 0, argument: Some(0) }),
        value,
    }
}

/// A geometry index of SRID 0 holding a point, or every third a line,
/// at each of `order`, and an empty point, row 99,999.
fn shapes<'a>(order: impl Iterator<Item = &'a (RowId, [f64; 2])>) -> Arc<dyn Index> {
    let index: Arc<dyn Index> = Arc::from(RTreeMethod::in_memory().create(&[data_type_with_srid(0).unwrap()]).unwrap());
    for (row, [x, y]) in order {
        let shape =
            if row % 3 == 0 { format!("LINESTRING ({x} {y}, {} {})", x + 4.0_f64, y + 1.0_f64) } else { format!("POINT ({x} {y})") };
        index.insert(Key(vec![geometry(&shape)]), *row).unwrap();
    }
    index.insert(Key(vec![geometry("POINT EMPTY")]), 99_999).unwrap();
    index
}

fn geometry(text: &str) -> Value {
    Geometry::from_wkt(text, 0).unwrap().to_value()
}

/// Verifies: [DESIGN] RULES.md D297, D1508, D1573. Of points and of
/// rectangles, every entry, and a window of comparisons, are cut into
/// stripes holding what the search finds, each entry once, and a copy
/// split otherwise, cut where the first was cut, holds the same entries
/// stripe by stripe.
#[test]
fn numeric_keys_are_cut_alike_on_copies_split_otherwise() {
    let at = points(6_000);
    let point_keys: Vec<(RowId, Key)> = at.iter().map(|(row, [x, y])| (*row, key(&[*x, *y]))).collect();
    let rectangles: Vec<(RowId, Key)> = at.iter().map(|(row, [x, y])| (*row, key(&[*x, *y, x + 3.0_f64, y + 2.5_f64]))).collect();
    let window = Probe::Columns(vec![constraint(0, CompOp::Ge, Value::Approx(200.0)), constraint(1, CompOp::Lt, Value::Approx(600.0))]);
    for (width, entries) in [(2, &point_keys), (4, &rectangles)] {
        let (first, other) = copies(width, entries);
        assert!(alike(&first, &other, &Probe::All, 16) > 8, "{width}: every entry in many stripes");
        assert!(alike(&first, &other, &window, 8) > 4, "{width}: a window in stripes");
    }
}

/// Verifies: [DESIGN] RULES.md D1573. Of a geometry index, every entry, an
/// intersection's window and a distance's are cut alike on copies split
/// otherwise. An empty geometry, projected to the origin, is of the
/// stripe holding 0.
#[test]
fn spatial_calls_are_cut_alike_and_an_empty_geometry_is_at_the_origin() {
    let at = points(4_000);
    let (first, other) = (shapes(at.iter()), shapes(at.iter().rev()));
    let area = intersects(geometry("POLYGON ((100 100, 700 100, 700 900, 100 900, 100 100))"));
    let near = Probe::Predicate {
        predicate: Box::new(Predicate { function: ScalarRef(Arc::new(GeometryFunction::Distance)), column: 0, argument: Some(1) }),
        value: window::within(geometry("POINT (500 500)"), Value::Approx(250.0), 1.0),
    };
    assert!(alike(&first, &other, &Probe::All, 16) > 8);
    assert!(alike(&first, &other, &area, 8) > 4, "an intersection in stripes");
    assert!(alike(&first, &other, &near, 8) > 4, "a distance in stripes");
    let (cuts, parts) = covering(&first, &Probe::All, 16);
    let zero = cuts.iter().position(|c| Some(0.0_f64) <= super::super::cut::x(c)).unwrap_or(cuts.len());
    assert!(parts[zero].iter().any(|(row, _)| *row == 99_999), "the empty geometry at 0");
}

/// Verifies: [DESIGN] RULES.md D1573. An empty index, one entry, entries
/// all equal, most 1, and a window finding nothing are each one part.
/// Cuts that do not ascend, or are not an R-tree's, cut nothing, nor is a
/// function's call of a numeric index cut.
#[test]
fn bounds_and_refusals() {
    let empty = numeric(2, &[]);
    assert_eq!(covering(&empty, &Probe::All, 8).1, vec![Vec::new()], "an empty index, one empty part");
    let one = numeric(2, &[(1, key(&[1.0_f64, 2.0_f64]))]);
    assert_eq!(covering(&one, &Probe::All, 8).1.concat().len(), 1, "one entry");
    let same: Vec<(RowId, Key)> = (0..2_000).map(|row| (row, key(&[5.0_f64, 5.0_f64]))).collect();
    let (cuts, parts) = covering(&numeric(2, &same), &Probe::All, 8);
    assert!(cuts.is_empty() && parts[0].len() == 2_000, "one centre, one part");
    let many = numeric(2, &points(3_000).into_iter().map(|(row, [x, y])| (row, key(&[x, y]))).collect::<Vec<_>>());
    assert!(covering(&many, &Probe::All, 1).0.is_empty(), "most 1, one part");
    let nothing = Probe::Compare { op: CompOp::Eq, value: Value::Null };
    assert_eq!(covering(&many, &nothing, 8), (Vec::new(), vec![Vec::new()]), "a window of nothing");
    let (high, low) = (vec![0xC0_u8; 8], vec![0x80_u8; 8]);
    assert!(Arc::clone(&many).ranges_at(&Probe::All, &[high, low]).is_none(), "descending");
    assert!(Arc::clone(&many).ranges_at(&Probe::All, &[vec![1_u8; 3]]).is_none(), "not a cut");
    let call = intersects(geometry("POINT (1 1)"));
    assert!(many.cuts(&call, 8).is_none() && Arc::clone(&many).ranges_at(&call, &[]).is_none(), "a call of a numeric index");
}

/// Verifies: [DESIGN] RULES.md D1570, D1573. A populated geometry index
/// cuts a probe of each kind, a spatial call among them, and a numeric
/// index each kind but a call, which the planner never asks it, exactly as
/// the method says before the read.
#[test]
fn an_r_tree_cuts_each_kind_of_probe_as_its_method_says() {
    let at = points(2_000);
    let area = intersects(geometry("POLYGON ((100 100, 700 100, 700 900, 100 900, 100 100))"));
    let probes = crate::index::cut_check::every_kind(&Value::Approx(300.0), vec![area]);
    assert_eq!(crate::index::cut_check::agrees(&shapes(at.iter()), crate::index::RTREE_METHOD, &probes), probes.len());
    let numeric = numeric(2, &at.iter().map(|(row, [x, y])| (*row, key(&[*x, *y]))).collect::<Vec<_>>());
    let probes = crate::index::cut_check::every_kind(&Value::Approx(300.0), Vec::new());
    assert_eq!(crate::index::cut_check::agrees(&numeric, crate::index::RTREE_METHOD, &probes), probes.len());
}

/// Verifies: [DESIGN] RULES.md R-TEST-8, D1570, D1573. MC/DC of
/// `cut_probe`, `geometry || !call`. A call of a numeric index is not cut,
/// a call of a geometry index is, the first condition deciding, and every
/// entry of a numeric index is, the second deciding.
#[test]
fn an_r_tree_cuts_a_probe_by_each_condition() {
    let call = intersects(geometry("POINT (1 1)"));
    assert!(!super::super::cut::cut_probe(false, &call), "both false");
    assert!(super::super::cut::cut_probe(true, &call), "geometry decides");
    assert!(super::super::cut::cut_probe(false, &Probe::All), "not a call decides");
}
