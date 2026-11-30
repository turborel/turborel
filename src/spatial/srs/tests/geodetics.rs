//! Requirements of the geodetic measures of a geographic system, read
//! through its axes and angular unit. Expected values are the GeographicLib
//! solutions of Karney 2013 that `geodesics.rs` and `polygons.rs` check.

use super::super::geodetic::Geodetic;
use super::system;

/// The WGS 84 datum of every system here.
macro_rules! datum {
    () => {
        r#"DATUM["WGS_1984",SPHEROID["s",6378137,298.257223563]],PRIMEM["G",0]"#
    };
}
/// WGS 84 in degrees, longitude first.
const DEGREES: &str = concat!(r#"GEOGCS["x","#, datum!(), r#",UNIT["degree",0.0174532925199433]]"#);
/// WGS 84 in grads, latitude first.
const GRADS_NORTH_FIRST: &str =
    concat!(r#"GEOGCS["x","#, datum!(), r#",UNIT["grad",0.015707963267948967],AXIS["Lat",NORTH],AXIS["Lon",EAST]]"#);
/// A projected system, which has no geodetic measures.
const PROJECTED: &str =
    concat!(r#"PROJCS["m",GEOGCS["x","#, datum!(), r#",UNIT["degree",0.0174532925199433]],PROJECTION["Mercator_1SP"],UNIT["metre",1]]"#);
/// Grads per degree.
const GRADS_PER_DEGREE: f64 = 400.0_f64 / 360.0_f64;
/// JFK and Heathrow, longitude and latitude in degrees.
const JFK: [f64; 2] = [-73.8_f64, 40.6_f64];
const LHR: [f64; 2] = [-0.5_f64, 51.6_f64];
/// The GeographicLib distance from JFK to Heathrow, metres.
const JFK_LHR: f64 = 5_551_759.400_f64;

/// The measures of `text`, which is geographic.
fn geodetic(text: &str) -> Geodetic {
    Geodetic::of(&system(text)).unwrap().unwrap()
}

/// Verifies: [ISO/IEC 13249-3:2016 §5.1.41 Description 4d iv] the distance
/// between two points of a geographic system is the geodesic's, to the
/// millimetre. A system of grads with latitude first stores the same
/// points otherwise and measures the same.
#[test]
fn point_distance_reads_the_axes_and_the_unit() {
    let degrees = geodetic(DEGREES);
    assert!((degrees.point_point(JFK, LHR).unwrap() - JFK_LHR).abs() < 0.001_f64);
    let grads = geodetic(GRADS_NORTH_FIRST);
    let stored = |[lon, lat]: [f64; 2]| [lat * GRADS_PER_DEGREE, lon * GRADS_PER_DEGREE];
    assert!((grads.point_point(stored(JFK), stored(LHR)).unwrap() - JFK_LHR).abs() < 0.001_f64);
    assert!((grads.length(&[stored(JFK), stored(LHR)]).unwrap() - JFK_LHR).abs() < 0.001_f64);
}

/// Verifies: [ISO/IEC 13249-3:2016 §8.1.2 Description 2a ii, §8.1.4
/// Description 2a ii] the area of a ring has no sign and its perimeter is
/// the geodesics'. The octant measures as the Planimeter does, either way
/// round. Its pole reads past 90 degrees through the rounded factor of a
/// degree and is still the pole.
#[test]
fn ring_area_has_no_sign() {
    let g = geodetic(DEGREES);
    let octant = [[0.0_f64, 90.0_f64], [0.0_f64, 0.0_f64], [90.0_f64, 0.0_f64], [0.0_f64, 90.0_f64]];
    let reversed: Vec<[f64; 2]> = octant.iter().rev().copied().collect();
    for ring in [octant.to_vec(), reversed] {
        let (perimeter, area) = g.ring(&ring).unwrap();
        assert!((perimeter - 30_022_685.0_f64).abs() < 1.0_f64, "{perimeter}");
        assert!((area - 63_758_202_715_511.0_f64).abs() < 1.0_f64, "{area}");
    }
}

/// Verifies: [ISO/IEC 13249-3:2016 §7.1.13 Description 2] the point a
/// distance along a geodesic lies that distance from its start and the
/// rest from its end, and is given in the system's own axes and unit.
#[test]
fn along_stays_on_the_geodesic() {
    let grads = geodetic(GRADS_NORTH_FIRST);
    let stored = |[lon, lat]: [f64; 2]| [lat * GRADS_PER_DEGREE, lon * GRADS_PER_DEGREE];
    let (a, b) = (stored(JFK), stored(LHR));
    let third = JFK_LHR / 3.0_f64;
    let p = grads.along(a, b, third).unwrap();
    assert!((grads.point_point(a, p).unwrap() - third).abs() < 0.001_f64);
    assert!((grads.point_point(p, b).unwrap() - (JFK_LHR - third)).abs() < 0.001_f64);
    assert!(grads.point_segment(p, [a, b]).unwrap() < 0.001_f64);
}

/// Verifies: [DESIGN] a latitude beyond a pole or a coordinate that is not
/// finite is no point of the ellipsoid, an invalid argument. A projected
/// system has no geodetic measures.
#[test]
fn points_off_the_ellipsoid_are_refused() {
    let g = geodetic(DEGREES);
    assert_eq!(g.point_point([0.0_f64, 91.0_f64], [0.0_f64, 0.0_f64]).unwrap_err().condition.subclass(), "F02");
    assert!(g.length(&[[f64::NAN, 0.0_f64], [0.0_f64, 0.0_f64]]).is_err());
    assert!(Geodetic::of(&system(PROJECTED)).unwrap().is_none());
}
