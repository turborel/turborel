//! Cell certificates checked against exact point location. Every point a
//! cell decides, by its label or the edges near the point, must be located
//! exactly as location locates it. The certificates must decide most
//! points, even where teeth are finer than the cells.

use super::*;
use crate::geometry::crossing::{self, Location};
use crate::geometry::tests::common::{dense_ring, subdivided_ring};

/// A comb, a base with `teeth` narrow teeth, so horizontal rays cross many
/// edges, the hard case for interval trees.
fn comb(teeth: u32) -> Shape {
    let mut ring = vec![[0.0_f64, 0.0_f64]];
    for t in 0..teeth {
        let x = f64::from(t) * 4.0_f64;
        ring.extend([[x + 1.0_f64, 1.0_f64], [x + 1.0_f64, 9.0_f64], [x + 3.0_f64, 9.0_f64], [x + 3.0_f64, 1.0_f64]]);
    }
    let end = f64::from(teeth) * 4.0_f64;
    ring.extend([[end, 1.0_f64], [end, 0.0_f64], [0.0_f64, 0.0_f64]]);
    Shape::Polygon(vec![ring])
}

/// The ring of a comb over [0, 10] x [0, 10] whose `teeth` are narrower
/// than a cell, so nearly every cell of its teeth is a boundary cell.
fn fine_comb(teeth: u32) -> Vec<Point> {
    let period = 10.0_f64 / f64::from(teeth);
    let mut ring = vec![[0.0_f64, 0.0_f64]];
    for t in 0..teeth {
        let x = f64::from(t) * period;
        ring.extend([[x, 1.0_f64], [x, 9.7_f64], [x + period * 0.5_f64, 9.7_f64], [x + period * 0.5_f64, 1.0_f64]]);
    }
    ring.extend([[10.0_f64, 1.0_f64], [10.0_f64, 0.0_f64], [0.0_f64, 0.0_f64]]);
    ring
}

/// A star of `points` spikes about (0, 0), with irrational-looking radii.
fn star(points: u32) -> Shape {
    let mut ring = Vec::new();
    for k in 0..points.saturating_mul(2) {
        let angle = f64::from(k) * std::f64::consts::PI / f64::from(points);
        let radius = if k % 2 == 0 { 10.0_f64 } else { 3.7_f64 };
        ring.push([radius * angle.cos(), radius * angle.sin()]);
    }
    ring.push(ring[0]);
    Shape::Polygon(vec![ring])
}

fn bounds(shape: &Shape) -> Bounds {
    shape.bounds().unwrap().unwrap()
}

fn name(location: Location) -> &'static str {
    match location {
        Location::Exterior => "exterior",
        Location::Boundary => "boundary",
        Location::Interior => "interior",
    }
}

/// Every decision on a grid of `steps` points a side, on the shape's
/// vertices and edge midpoints, and on `extra` points, agrees with exact
/// location. Returns the share decided.
fn agree_at(shape: &Shape, steps: u32, extra: &[Point]) -> f64 {
    let budget = MemoryBudget::new(usize::MAX);
    let cells = Cells::new(shape, bounds(shape), &budget).expect("certificates for the shape");
    let tree = EdgeTree::new(shape, edges(shape).unwrap(), &budget).unwrap();
    let [x0, y0] = bounds(shape).lower();
    let [x1, y1] = bounds(shape).upper();
    let (mut decided, mut total) = (0_u32, 0_u32);
    let mut check = |point: Point| {
        let decision = cells.decide(point, || Some(&*tree));
        if let Some(location) = decision {
            let exact = crossing::locate(point, shape);
            assert!(location == exact, "{point:?} is {}, not {}", name(exact), name(location));
        }
        total = total.saturating_add(1);
        decided = decided.saturating_add(u32::from(decision.is_some()));
    };
    for i in 0..=steps {
        for j in 0..=steps {
            let (u, v) = (f64::from(i) / f64::from(steps), f64::from(j) / f64::from(steps));
            check([x0 + (x1 - x0) * u, y0 + (y1 - y0) * v]);
        }
    }
    for ring in polygons(shape).unwrap().into_iter().flatten() {
        for (a, b) in segments(ring) {
            check(a);
            check([f64::midpoint(a[0], b[0]), f64::midpoint(a[1], b[1])]);
        }
    }
    extra.iter().copied().for_each(&mut check);
    f64::from(decided) / f64::from(total)
}

fn agree(shape: &Shape) -> f64 {
    agree_at(shape, 200, &[])
}

/// Verifies: [DESIGN] D85. Every point a cell certificate decides, by
/// its label or by the edges near it, it locates as exact location does,
/// for shells with holes in either direction, multipolygons, combs and
/// stars, its vertices and edge midpoints included. Nearly all points are
/// decided.
#[test]
fn certificates_agree_with_exact_location() {
    let mut hole = dense_ring(2.0_f64, 8.0_f64);
    hole.reverse();
    let holed = Shape::Polygon(vec![dense_ring(0.0_f64, 10.0_f64), hole]);
    let multi = Shape::Multi(MULTIPOLYGON, vec![holed.clone(), Shape::Polygon(vec![dense_ring(12.0_f64, 14.0_f64)])]);
    for (shape, least) in [(holed, 0.95_f64), (multi, 0.95_f64), (comb(64), 0.95_f64), (star(40), 0.95_f64)] {
        let share = agree(&shape);
        assert!(share >= least, "decided only {share} of {shape:?}");
    }
}

/// Verifies: [DESIGN] D85. Teeth narrower than a cell leave nearly every
/// cell of a comb a boundary cell. One ring's edges near a point still
/// decide it, as exact location does, in a comb, a comb with a hole, and
/// one part of a multipolygon of combs.
#[test]
fn edges_near_a_point_decide_cells_finer_teeth_cross() {
    let comb = Shape::Polygon(vec![fine_comb(200)]);
    let mut hole = subdivided_ring(&[[2.0_f64, 0.2_f64], [8.0_f64, 0.2_f64], [8.0_f64, 0.8_f64], [2.0_f64, 0.2_f64]]);
    hole.reverse();
    let holed = Shape::Polygon(vec![fine_comb(200), hole]);
    let far = Shape::Polygon(vec![dense_ring(20.0_f64, 21.0_f64)]);
    let parts = Shape::Multi(MULTIPOLYGON, vec![comb.clone(), far]);
    for shape in [comb, holed, parts] {
        let share = agree_at(&shape, 120, &[]);
        assert!(share >= 0.99_f64, "decided only {share}");
    }
}

/// Verifies: [DESIGN] D85. Vertices on cells' right sides and centre
/// lines, edges through the corners of a point's path and along a cell's
/// side are placed as they lie just off the path. Every point is decided,
/// and as exact location decides it.
#[test]
fn ties_on_a_points_path_are_placed_by_slope() {
    let shell = dense_ring(0.0_f64, 64.0_f64);
    // The shell's 64 edges and the hole's 40 fix the grid before the hole
    // is drawn on it.
    let grid = Grid::new(bounds(&Shape::Polygon(vec![shell.clone()])), 104, CELLS_PER_EDGE).unwrap();
    let side = |col: usize| grid.column_start(col).unwrap();
    let mut hole = Vec::new();
    // Pairs on one side make edges along it, between centre lines.
    for (i, col) in (10..70_usize).step_by(6).flat_map(|col| [col, col]).enumerate() {
        hole.push([side(col), grid.centre(if i.is_multiple_of(2) { 20 } else { 27 }).unwrap()]);
    }
    for (i, col) in (11..71_usize).step_by(3).enumerate().rev() {
        hole.push([side(col), grid.row_start(if i.is_multiple_of(2) { 60 } else { 65 }).unwrap()]);
    }
    hole.push(hole[0]);
    let shape = Shape::Polygon(vec![shell, hole.clone()]);
    assert_eq!(edges(&shape), Some(104));
    let step = side(1) - side(0);
    let mut extra = Vec::new();
    for [x, y] in hole {
        for dx in [-step / 3.0_f64, -step / 1024.0_f64, 0.0_f64, step / 3.0_f64] {
            for dy in [-step / 4.0_f64, 0.0_f64, step / 4.0_f64, step / 2.0_f64] {
                extra.push([x + dx, y + dy]);
            }
        }
    }
    let decided = agree_at(&shape, 100, &extra);
    assert!(decided >= 1.0_f64, "decided only {decided}");
}

/// A subdivided ring around the rectangle from (`x0`, `y0`) to (`x1`, `y1`).
fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Point> {
    subdivided_ring(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]])
}

/// Verifies: [DESIGN] D85. Cells several rings' edges may touch, and cells
/// whose one ring does not decide them alone, are located as exact
/// location locates them. The cases are a hole hugging its shell, parts
/// sharing sides and corners, holes near each other, holes near each other
/// inside a third hole listed before or after them, a hole crossing its
/// shell, overlapping parts and a holed part another covers. Nearly every
/// point is decided. Rows whose rings outgrow the room to note them stay
/// exact.
#[test]
fn cells_several_rings_touch_are_decided_by_their_rings() {
    let mut hugging = dense_ring(0.02_f64, 9.98_f64);
    hugging.reverse();
    let hugged = Shape::Polygon(vec![dense_ring(0.0_f64, 10.0_f64), hugging]);
    let mut tiles = Vec::new();
    for i in 0..4_u32 {
        for j in 0..4_u32 {
            let (x, y) = (f64::from(i) * 2.5_f64, f64::from(j) * 2.5_f64);
            tiles.push(Shape::Polygon(vec![rectangle(x, y, x + 2.5_f64, y + 2.5_f64)]));
        }
    }
    let tiles = Shape::Multi(MULTIPOLYGON, tiles);
    let shell = dense_ring(0.0_f64, 10.0_f64);
    let (left, right, outer) = (rectangle(3.0, 3.0, 4.99, 7.0), rectangle(5.01, 3.0, 7.0, 7.0), rectangle(1.0, 1.0, 9.0, 9.0));
    let near_holes = Shape::Polygon(vec![shell.clone(), left.clone(), right.clone()]);
    let outer_first = Shape::Polygon(vec![shell.clone(), outer.clone(), left.clone(), right.clone()]);
    let outer_last = Shape::Polygon(vec![shell.clone(), left, right, outer]);
    let crossing = Shape::Polygon(vec![shell.clone(), dense_ring(5.0_f64, 15.0_f64)]);
    let overlapping =
        Shape::Multi(MULTIPOLYGON, vec![Shape::Polygon(vec![shell.clone()]), Shape::Polygon(vec![dense_ring(5.0_f64, 15.0_f64)])]);
    let mut inner_hole = dense_ring(2.02_f64, 7.98_f64);
    inner_hole.reverse();
    let covered =
        Shape::Multi(MULTIPOLYGON, vec![Shape::Polygon(vec![dense_ring(2.0_f64, 8.0_f64), inner_hole]), Shape::Polygon(vec![shell])]);
    for shape in [hugged, tiles, near_holes, outer_first, outer_last, crossing, overlapping, covered] {
        let decided = agree_at(&shape, 150, &[]);
        assert!(decided >= 0.999_f64, "decided only {decided} of {shape:?}");
    }
    let crowded = Shape::Multi(
        MULTIPOLYGON,
        vec![Shape::Polygon(vec![rectangle(0.0, 0.0, 10.0, 0.01)]), Shape::Polygon(vec![rectangle(0.0, 0.02, 10.0, 0.03)])],
    );
    agree_at(&crowded, 100, &[]);
}

/// A polygon whose right side lies one unit in the last place left of a
/// cell side at a negative coordinate, where subtracting the grid's shift
/// rounds, with a zigzag left side. Or the same with its axes swapped, so
/// the side is its top.
fn below_a_side(side: f64, swapped: bool) -> Shape {
    let mut ring = vec![[side, -32.0_f64], [side, 32.0_f64]];
    for k in 0..=32_u32 {
        let x = if k.is_multiple_of(2) { -63.0_f64 } else { -62.0_f64 };
        ring.push([x, 32.0_f64 - 2.0_f64 * f64::from(k)]);
    }
    ring.push([side, -32.0_f64]);
    if swapped {
        ring = ring.into_iter().map(|[x, y]| [y, x]).collect();
    }
    Shape::Polygon(vec![ring])
}

/// Verifies: [DESIGN] D85. A point's cell is found exactly where
/// subtracting the grid's shift from a negative coordinate rounds. Points
/// on, just left of and just right of a side one unit in the last place
/// below a cell's side, and the same across a top, are located as exact
/// location locates them.
#[test]
fn cells_are_found_exactly_below_negative_sides() {
    // -(1 - 2^-8 + 2^-53). Its difference with 2^-8 is a tie that rounds
    // to -1.
    let side = -(0.996_093_75_f64 + f64::EPSILON / 2.0_f64);
    for swapped in [false, true] {
        let shape = below_a_side(side, swapped);
        let mut extra = Vec::new();
        for y in [-31.5_f64, -7.25_f64, 0.5_f64, 13.0_f64, 31.5_f64] {
            for x in [side.next_down(), side, side.next_up()] {
                extra.push(if swapped { [y, x] } else { [x, y] });
            }
        }
        agree_at(&shape, 60, &extra);
    }
}

/// Verifies: [DESIGN] D85. Preparation never changes a result, even for
/// topology the predicates require to be valid. A hole outside its shell
/// and overlapping parts are labelled as exact location reads them.
#[test]
fn invalid_topology_is_labelled_as_location_reads_it() {
    let outside_hole = Shape::Polygon(vec![dense_ring(0.0_f64, 10.0_f64), dense_ring(20.0_f64, 30.0_f64)]);
    let overlapping = Shape::Multi(
        MULTIPOLYGON,
        vec![Shape::Polygon(vec![dense_ring(0.0_f64, 10.0_f64)]), Shape::Polygon(vec![dense_ring(5.0_f64, 15.0_f64)])],
    );
    let bowtie = Shape::Polygon(vec![subdivided_ring(&[
        [0.0_f64, 0.0_f64],
        [10.0_f64, 10.0_f64],
        [10.0_f64, 0.0_f64],
        [0.0_f64, 10.0_f64],
        [0.0_f64, 0.0_f64],
    ])]);
    for shape in [outside_hole, overlapping, bowtie] {
        agree(&shape);
    }
}

/// Verifies: [DESIGN] D38, D85. Certificates are refused, leaving exact
/// location, for too few edges, a refused reservation, and coordinates
/// whose units in the last place approach a cell. They still agree with
/// location near the largest finite coordinates they accept.
#[test]
fn certificates_decline_what_they_cannot_make_exactly() {
    let budget = MemoryBudget::new(usize::MAX);
    let small = Shape::Polygon(vec![vec![[0.0_f64, 0.0_f64], [1.0_f64, 0.0_f64], [0.0_f64, 1.0_f64], [0.0_f64, 0.0_f64]]]);
    assert!(Cells::new(&small, bounds(&small), &budget).is_none(), "too few edges");
    let shape = comb(64);
    assert!(Cells::new(&shape, bounds(&shape), &MemoryBudget::new(16)).is_none(), "refused room");
    let far = Shape::Polygon(vec![dense_ring(1.0e15_f64, 1.0e15_f64 + 8.0_f64)]);
    assert!(Cells::new(&far, bounds(&far), &budget).is_none(), "cells near a coordinate's last place");
    let huge = Shape::Polygon(vec![dense_ring(-1.0e300_f64, 1.0e300_f64)]);
    agree(&huge);
    let tiny = Shape::Polygon(vec![dense_ring(-1.0e-300_f64, 1.0e-300_f64)]);
    assert!(Cells::new(&tiny, bounds(&tiny), &budget).is_none(), "cells too small to be exact");
}

/// Verifies: [DESIGN] D38. Certificates reserve their cells from the
/// budget and give them back when dropped.
#[test]
fn certificates_hold_their_room_until_dropped() {
    let budget = MemoryBudget::new(usize::MAX);
    let shape = comb(64);
    let cells = Cells::new(&shape, bounds(&shape), &budget).unwrap();
    assert!(budget.reserved() >= cells.states.len());
    drop(cells);
    assert_eq!(budget.reserved(), 0);
}

/// Verifies: [DESIGN] D85. The bounds a polygon's cells put on a point's
/// distance to it hold for points of every cell, on cell sides and beyond
/// the grid, of a comb, a star and a holed square. The exact minimum over
/// the edges, zero inside, lies within them. They decide four of five
/// points within sixteen cells, the bands of undecided points lying along
/// the polygon's offset by that radius.
#[test]
fn distance_bounds_hold_within_and_beyond_the_grid() {
    use crate::geometry::Geometry;
    use crate::memory::MemoryBudget;
    let budget = Arc::new(MemoryBudget::new(usize::MAX));
    for shape in [comb(40), star(64), Shape::Polygon(vec![dense_ring(0.0, 10.0), dense_ring(2.0, 8.0)])] {
        let geometry = Geometry::of(shape, 0).unwrap();
        let bounds = geometry.bounds().unwrap();
        let cells = Cells::new(&geometry.shape, bounds, &budget).unwrap();
        let ([x0, y0], [x1, y1]) = (bounds.lower(), bounds.upper());
        let side = cells.grid.side();
        let mut xs: Vec<f64> = (0..=120_u32).map(|i| x0 - 3.0_f64 + (x1 - x0 + 6.0_f64) * f64::from(i) / 120.0_f64).collect();
        let mut ys: Vec<f64> = (0..=120_u32).map(|j| y0 - 3.0_f64 + (y1 - y0 + 6.0_f64) * f64::from(j) / 120.0_f64).collect();
        xs.extend((0..cells.grid.cols).step_by(7).map(|col| cells.grid.column_start(col).unwrap()));
        ys.extend((0..cells.grid.rows).step_by(5).map(|row| cells.grid.row_start(row).unwrap()));
        let (mut all, mut close) = (0_u32, 0_u32);
        for &x in &xs {
            for &y in &ys {
                let point = Geometry::point(x, y, 0).unwrap();
                let exact = geometry.distance(&point).unwrap().unwrap();
                let (lower, upper) = cells.measure_bounds([x, y], &budget).unwrap();
                assert!(lower <= exact && exact <= upper, "{x} {y}: {exact} not within {lower}..{upper}");
                all += 1;
                close += u32::from(upper < 16.0_f64 * side || lower > 16.0_f64 * side);
            }
        }
        assert!(close * 5 >= all * 4, "{close} of {all} points are decided within sixteen cells");
    }
}
