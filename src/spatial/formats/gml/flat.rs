//! A value read from GML made 2D. ISO/IEC 13249-3:2016 (DIS, SC32 N2593)
//! §5.1.60 D5 reads z only when every position has one. Otherwise every z
//! is set to zero, and so is every m, which GML never has (D6).

use crate::spatial::curves::types::{Coord, Curve, Placement};
use crate::spatial::formats::tree::{Body, Collection, Surface};

/// `body` with every z and m set to zero, in place.
pub(super) fn flatten(mut body: Body) -> Body {
    flat_body(&mut body);
    body
}

fn flat_coord(c: &mut Coord) {
    c.z = 0.0_f64;
    c.m = 0.0_f64;
}

fn flat_all(coords: &mut [Coord]) {
    coords.iter_mut().for_each(flat_coord);
}

fn flat_rings(rings: &mut [Vec<Coord>]) {
    for ring in rings {
        flat_all(ring);
    }
}

fn flat_placement(p: &mut Placement) {
    flat_coord(&mut p.location);
    for d in &mut p.directions {
        d.z = 0.0_f64;
    }
}

fn flat_curve(c: &mut Curve) {
    match c {
        Curve::LineString(p) | Curve::CircularString(p) | Curve::Circle(p) | Curve::GeodesicString(p) => flat_all(p),
        Curve::Elliptical(e) => e.iter_mut().for_each(|e| flat_placement(&mut e.placement)),
        Curve::Nurbs(n) => n.iter_mut().flat_map(|n| n.points.iter_mut()).for_each(|p| flat_coord(&mut p.point)),
        Curve::Clothoid(k) => k.iter_mut().for_each(|k| flat_placement(&mut k.placement)),
        Curve::Spiral(s) => s.iter_mut().for_each(|s| flat_placement(&mut s.placement)),
        Curve::Compound(parts) => parts.iter_mut().for_each(flat_curve),
    }
}

fn flat_surface(s: &mut Surface) {
    match s {
        Surface::CurvePolygon(rings) => rings.iter_mut().for_each(flat_curve),
        Surface::Polygon(rings) => flat_rings(rings),
        Surface::Triangle(ring) => flat_all(ring),
        Surface::Polyhedral(patches) => patches.iter_mut().for_each(|p| flat_rings(p)),
        Surface::Tin(tin) => {
            flat_rings(&mut tin.triangles);
            tin.elements.iter_mut().for_each(|e| flat_body(&mut e.body));
        }
        Surface::Compound(parts) => parts.iter_mut().for_each(flat_surface),
    }
}

fn flat_body(b: &mut Body) {
    match b {
        Body::Point(p) => p.iter_mut().for_each(flat_coord),
        Body::Curve(c) => flat_curve(c),
        Body::Surface(s) => flat_surface(s),
        Body::Solid(shells) => shells.iter_mut().for_each(flat_surface),
        Body::Collection(c) => match c {
            Collection::Geometry(items) => items.iter_mut().for_each(flat_body),
            Collection::MultiPoint(points) => points.iter_mut().flatten().for_each(flat_coord),
            Collection::MultiCurve(curves) => curves.iter_mut().for_each(flat_curve),
            Collection::MultiLineString(lines) => flat_rings(lines),
            Collection::MultiSurface(surfaces) => surfaces.iter_mut().for_each(flat_surface),
            Collection::MultiPolygon(polygons) => polygons.iter_mut().for_each(|p| flat_rings(p)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spatial::curves::types::{Elliptical, Vector};

    /// Verifies: [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §5.1.60 D5, D6]
    /// every z and m of a value read as 2D is zero, down to a nested
    /// curve's points and a placement's location and directions.
    #[test]
    fn every_z_and_m_is_zeroed() {
        let placement = Placement { location: Coord::xyzm(1.0, 2.0, 3.0, 4.0), directions: vec![Vector { x: 1.0, y: 0.0, z: 5.0 }] };
        let ellipse = Elliptical { placement, u_axis: 1.0, v_axis: 1.0, start: 0.0, end: 1.0, measures: None };
        let line = Curve::LineString(vec![Coord::xyz(0.0, 0.0, 7.0), Coord::xyzm(1.0, 1.0, 8.0, 9.0)]);
        let body = Body::Collection(Collection::MultiCurve(vec![Curve::Compound(vec![line]), Curve::Elliptical(Some(ellipse))]));
        let Body::Collection(Collection::MultiCurve(curves)) = flatten(body) else { panic!("not a multicurve") };
        let [Curve::Compound(parts), Curve::Elliptical(Some(e))] = curves.as_slice() else { panic!("{curves:?}") };
        let [Curve::LineString(points)] = parts.as_slice() else { panic!("{parts:?}") };
        assert_eq!(*points, [Coord::xy(0.0, 0.0), Coord::xy(1.0, 1.0)]);
        assert_eq!(e.placement.location, Coord::xy(1.0, 2.0));
        assert_eq!(e.placement.directions, [Vector { x: 1.0, y: 0.0, z: 0.0 }]);
    }
}
