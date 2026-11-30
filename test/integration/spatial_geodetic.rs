//! The geodetic unit forms of values of a geographic system through SQL
//! [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §5.1.41, §7.1.2, §7.1.11,
//! §7.1.13, §8.1.2, §8.1.4]. Expected values are the GeographicLib
//! solutions on WGS 84 (Karney 2013), SRID 4326 with longitude first.

use turborel::db::{Database, Session};
use turborel::value::Value;

use crate::common::{rows, state};

/// JFK and Heathrow in SRID 4326.
const JFK: &str = "ST_POINT(-73.8, 40.6, 4326)";
const LHR: &str = "ST_POINT(-0.5, 51.6, 4326)";
/// The line string between them.
const JFK_LHR_LINE: &str = "ST_LINEFROMTEXT('LINESTRING (-73.8 40.6, -0.5 51.6)', 4326)";
/// The GeographicLib distance from JFK to Heathrow, metres.
const JFK_LHR: f64 = 5_551_759.400_f64;
/// The octant from the equator to the pole between the prime meridian and
/// 90 degrees east.
const OCTANT: &str = "ST_GEOMFROMTEXT('POLYGON ((0 0, 90 0, 0 90, 0 0))', 4326)";
/// The Planimeter's perimeter, metres, and area, square metres, of it.
const OCTANT_PERIMETER: f64 = 30_022_685.0_f64;
const OCTANT_AREA: f64 = 63_758_202_715_511.0_f64;

fn session() -> (Database, Session) {
    let db = Database::new();
    db.set_setting("SQL.FUNCTION_CALLS", &Value::Char("ON".into())).unwrap();
    let a = db.session("A");
    (db, a)
}

/// The number `sql` gives.
fn number(a: &Session, sql: &str) -> f64 {
    let found = rows(a, &format!("VALUES {sql}")).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    let [value] = found.as_slice() else { panic!("{sql}: {found:?}") };
    value.parse().unwrap_or_else(|e| panic!("{sql}: {value}: {e}"))
}

/// Asserts `sql` gives `expected` to within `within`.
fn near(a: &Session, sql: &str, expected: f64, within: f64) {
    let got = number(a, sql);
    assert!((got - expected).abs() <= within, "{sql}: {got} for {expected}");
}

/// Verifies: [ISO/IEC 13249-3:2016 §5.1.41 Description 4d] a regression
/// test. ST_Distance in a unit of values of a geographic system is the
/// geodetic distance, which the old code refused with 2FF14 because it
/// only scaled the planar distance by a linear unit. Points measure as the
/// geodesic between them, a point and a line as the nearest point of the
/// line's geodesic, and values that meet as zero. The form without a unit
/// stays in the coordinates.
#[test]
fn distance_in_a_unit_is_geodetic() {
    let (_db, a) = session();
    near(&a, &format!("ST_DISTANCE({JFK}, {LHR}, 'METRE')"), JFK_LHR, 0.001_f64);
    near(&a, &format!("ST_DISTANCE({JFK}, {LHR}, 'KILOMETRE')"), JFK_LHR / 1000.0_f64, 1e-6_f64);
    near(&a, &format!("{JFK}.ST_DISTANCE({LHR}, 'METRE')"), JFK_LHR, 0.001_f64);
    let degree = number(&a, "ST_DISTANCE(ST_POINT(0, 1, 4326), ST_POINT(0, 0, 4326), 'METRE')");
    let equator = "ST_LINEFROMTEXT('LINESTRING (-1 0, 1 0)', 4326)";
    near(&a, &format!("ST_DISTANCE(ST_POINT(0, 1, 4326), {equator}, 'METRE')"), degree, 0.001_f64);
    let cross = "ST_LINEFROMTEXT('LINESTRING (0 -1, 0 1)', 4326)";
    near(&a, &format!("ST_DISTANCE({cross}, {equator}, 'METRE')"), 0.0_f64, 0.0_f64);
    near(&a, &format!("ST_DISTANCE({JFK}, {LHR})"), 73.3_f64.hypot(11.0_f64), 1e-9_f64);
}

/// Verifies: [ISO/IEC 13249-3:2016 §7.1.2 Description 4, §8.1.2 Description
/// 4, §8.1.4 Description 4] a regression test. ST_Length, ST_Area and
/// ST_Perimeter in a unit of values of a geographic system are geodetic,
/// which the old code refused with 2FF14. Line strings and geodesic
/// strings measure along geodesics, and the octant has the Planimeter's
/// area and perimeter.
#[test]
fn length_area_and_perimeter_in_a_unit_are_geodetic() {
    let (_db, a) = session();
    near(&a, &format!("ST_LENGTH({JFK_LHR_LINE}, 'METRE')"), JFK_LHR, 0.001_f64);
    let geodesic = "ST_GEODESICFROMTXT('GEODESICSTRING (-73.8 40.6, -0.5 51.6)', 4326)";
    near(&a, &format!("ST_LENGTH({geodesic}, 'METRE')"), JFK_LHR, 0.001_f64);
    near(&a, "ST_LENGTH(ST_GEOMFROMTEXT('LINESTRING (0 0, 0 90)', 4326), 'METRE')", 10_001_965.729_f64, 0.001_f64);
    near(&a, &format!("ST_AREA({OCTANT}, 'METRE')"), OCTANT_AREA, 1.0_f64);
    near(&a, &format!("ST_AREA({OCTANT}, 'KILOMETRE')"), OCTANT_AREA / 1.0e6_f64, 1e-6_f64);
    near(&a, &format!("ST_PERIMETER({OCTANT}, 'METRE')"), OCTANT_PERIMETER, 1.0_f64);
    let holed = "ST_GEOMFROMTEXT('POLYGON ((0 0, 90 0, 0 90, 0 0), (10 10, 10 20, 20 10, 10 10))', 4326)";
    let hole = "ST_GEOMFROMTEXT('POLYGON ((10 10, 20 10, 10 20, 10 10))', 4326)";
    let less = number(&a, &format!("ST_AREA({OCTANT}, 'METRE') - ST_AREA({hole}, 'METRE')"));
    near(&a, &format!("ST_AREA({holed}, 'METRE')"), less, 1.0_f64);
    let both = number(&a, &format!("ST_PERIMETER({OCTANT}, 'METRE') + ST_PERIMETER({hole}, 'METRE')"));
    near(&a, &format!("ST_PERIMETER({holed}, 'METRE')"), both, 0.001_f64);
}

/// Verifies: [ISO/IEC 13249-3:2016 §7.1.11 Description 4, §7.1.13
/// Description 4] a regression test. ST_PointAtDistance and
/// ST_DistanceToPoint in a unit of a curve of a geographic system measure
/// along its geodesics, which the old code refused with 2FF14. A distance
/// beyond the curve is 2FF79, a point off it 2FF80, and a latitude beyond
/// a pole an invalid argument.
#[test]
fn curve_measures_in_a_unit_are_geodetic() {
    let (_db, a) = session();
    let at = format!("{JFK_LHR_LINE}.ST_POINTATDISTANCE(1E3, 'KILOMETRE')");
    near(&a, &format!("ST_DISTANCE({JFK}, {at}, 'METRE')"), 1.0e6_f64, 0.001_f64);
    near(&a, &format!("{JFK_LHR_LINE}.ST_DISTANCETOPOINT({at}, 'KILOMETRE')"), 1.0e3_f64, 1e-6_f64);
    near(&a, &format!("{JFK_LHR_LINE}.ST_DISTANCETOPOINT({LHR}, 'METRE')"), JFK_LHR, 0.001_f64);
    assert_eq!(state(&a, &format!("VALUES {JFK_LHR_LINE}.ST_POINTATDISTANCE(6E3, 'KILOMETRE')")), "2FF79");
    assert_eq!(state(&a, &format!("VALUES {JFK_LHR_LINE}.ST_DISTANCETOPOINT(ST_POINT(0, 0, 4326), 'METRE')")), "2FF80");
    assert_eq!(state(&a, "VALUES ST_DISTANCE(ST_POINT(0, 91, 4326), ST_POINT(0, 0, 4326), 'METRE')"), "2FF02");
}
