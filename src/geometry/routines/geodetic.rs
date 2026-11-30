//! [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §5.1.41 Description 4, §7.1.2,
//! §7.1.11, §7.1.13, §8.1.2, §8.1.4] The unit forms of a value of a
//! `<geographic cs>`. Its coordinates are angles, so a length, distance or
//! area in a linear unit is a geodetic one, on the system's ellipsoid
//! (`spatial::srs::geodetic`, RULES.md D122). It is computed in metres and
//! converted to the unit named. The forms without a unit measure in the
//! coordinates, the implementation-defined unit of §5.1.41 Description
//! 2b ii, as the indexes bound them.
//!
//! A segment between two points is the shortest geodesic between them, as
//! a geodesic string's is [§7.5]. A curve of arcs or a parametric curve is
//! drawn in the coordinates, so it is measured along the points of its
//! linear form (ST_CurveToLine).

use std::collections::BTreeMap;

use super::units::fault;
use crate::error::{Result, SqlState};
use crate::geometry::Systems;
use crate::geometry::model::Geom;
use crate::geometry::observers::Exact;
use crate::geometry::representations::spatial;
use crate::spatial::curves::geodesy::Planar;
use crate::spatial::curves::linearize::Tolerance;
use crate::spatial::curves::observe;
use crate::spatial::curves::types::{Coord, Curve};
use crate::spatial::formats::model::from_geom;
use crate::spatial::formats::tree::{Body, Collection, Surface};
use crate::spatial::srs::fault::Outcome;
use crate::spatial::srs::geodetic::Geodetic;
use crate::spatial::srs::system::{self, SpatialRefSys};
use crate::value::Value;

/// A stored point.
type Point = [f64; 2];

/// An edge by the bits of its ends, the lesser first.
type Edge = ([u64; 2], [u64; 2]);

/// \[DESIGN\] How far from a curve, in metres, a point still lies on it for
/// ST_DistanceToPoint. It is far below any survey's precision and far
/// above the rounding of the geodesic problems.
const ON_CURVE_METRES: f64 = 1.0e-3;

/// The geodetic measures of SRID `srid`, if its system is geographic. A
/// system that is not known is left to the unit form, which raises what
/// it raises for it.
///
/// # Errors
///
/// The system's fault if its ellipsoid or axes are invalid.
pub(crate) fn of(srid: i32, systems: Systems<'_>) -> Result<Option<Geodetic>> {
    if srid == system::UNSPECIFIED {
        return Ok(None);
    }
    let Ok(found) = SpatialRefSys::from_srid_in(srid, systems) else { return Ok(None) };
    let Some(cs) = found.definition() else { return Ok(None) };
    ok(Geodetic::of(cs))
}

/// The SQL exception of an engine fault.
fn ok<T>(outcome: Outcome<T>) -> Result<T> {
    outcome.map_err(|f| fault(&f))
}

/// The point (x, y) of `c`.
fn xy(c: &Coord) -> Point {
    [c.x, c.y]
}

/// The coordinates of `c`, each joined to the next by a geodesic. A
/// compound curve's members follow one another, each starting where the
/// last ends. Another curve's are those of its linear form.
///
/// # Errors
///
/// As ST_CurveToLine, of a curve it cannot approximate.
fn coords_of(c: &Curve) -> Result<Vec<Coord>> {
    match c {
        Curve::LineString(p) | Curve::GeodesicString(p) => Ok(p.clone()),
        Curve::Compound(members) => {
            let mut out = Vec::new();
            for member in members {
                out.extend(coords_of(member)?);
            }
            Ok(out)
        }
        Curve::CircularString(_) | Curve::Circle(_) | Curve::Elliptical(_) | Curve::Nurbs(_) | Curve::Clothoid(_) | Curve::Spiral(_) => {
            observe::curve_to_line(c, &Tolerance::DEFAULT, &Planar)
        }
    }
}

/// The points of `c`, as `coords_of` reads them.
fn curve_points(c: &Curve) -> Result<Vec<Point>> {
    Ok(coords_of(c)?.iter().map(xy).collect())
}

/// The points of a ring of coordinates.
fn ring_points(ring: &[Coord]) -> Vec<Point> {
    ring.iter().map(xy).collect()
}

/// The rings of `s`, if it is one polygon.
fn polygon_rings(s: &Surface) -> Result<Option<Vec<Vec<Point>>>> {
    Ok(match s {
        Surface::CurvePolygon(rings) => Some(rings.iter().map(curve_points).collect::<Result<_>>()?),
        Surface::Polygon(rings) => Some(rings.iter().map(|r| ring_points(r.as_slice())).collect()),
        Surface::Triangle(ring) => Some(vec![ring_points(ring)]),
        Surface::Polyhedral(_) | Surface::Tin(_) | Surface::Compound(_) => None,
    })
}

/// Adds the patches of `s`, each a polygon's rings, to `out`.
fn patches(s: &Surface, out: &mut Vec<Vec<Vec<Point>>>) -> Result<()> {
    match s {
        Surface::CurvePolygon(_) | Surface::Polygon(_) | Surface::Triangle(_) => out.extend(polygon_rings(s)?),
        Surface::Polyhedral(p) => out.extend(p.iter().map(|rings| rings.iter().map(|r| ring_points(r.as_slice())).collect())),
        Surface::Tin(t) => out.extend(t.triangles.iter().map(|r| vec![ring_points(r)])),
        Surface::Compound(parts) => parts.iter().try_for_each(|p| patches(p, out))?,
    }
    Ok(())
}

/// The area of a polygon of `rings`, its exterior's less its holes'.
fn polygon_area(rings: &[Vec<Point>], geo: &Geodetic) -> Result<f64> {
    let mut area = 0.0_f64;
    for (at, ring) in rings.iter().enumerate() {
        let (_, a) = ok(geo.ring(ring))?;
        area += if at == 0 { a } else { -a };
    }
    Ok(area.max(0.0_f64))
}

/// The perimeter of a polygon of `rings`, the length of every ring.
fn polygon_perimeter(rings: &[Vec<Point>], geo: &Geodetic) -> Result<f64> {
    rings.iter().map(|ring| ok(geo.length(ring))).sum()
}

/// The length of the edges of `patches` that bound one patch alone, their
/// boundary [§8.1.4]. An edge two patches share is no part of it.
fn boundary_length(patches: &[Vec<Vec<Point>>], geo: &Geodetic) -> Result<f64> {
    let key = |p: Point| p.map(f64::to_bits);
    let mut counted: BTreeMap<Edge, (Point, Point, usize)> = BTreeMap::new();
    for ring in patches.iter().flatten() {
        for pair in ring.windows(2) {
            let [a, b] = pair else { continue };
            let edge = if key(*a) <= key(*b) { (key(*a), key(*b)) } else { (key(*b), key(*a)) };
            let entry = counted.entry(edge).or_insert((*a, *b, 0));
            entry.2 = entry.2.saturating_add(1);
        }
    }
    counted.values().filter(|(_, _, n)| *n == 1).map(|(a, b, _)| ok(geo.point_point(*a, *b))).sum()
}

/// The area or perimeter, square metres or metres, of the surface `s`.
fn of_surface(which: Exact, s: &Surface, geo: &Geodetic) -> Result<f64> {
    if let Some(rings) = polygon_rings(s)? {
        return if which == Exact::Area { polygon_area(&rings, geo) } else { polygon_perimeter(&rings, geo) };
    }
    let mut all = Vec::new();
    patches(s, &mut all)?;
    if which == Exact::Area {
        return all.iter().map(|rings| polygon_area(rings, geo)).sum();
    }
    boundary_length(&all, geo)
}

/// The sum of the measure of each of `surfaces`.
fn of_surfaces(which: Exact, surfaces: &[Surface], geo: &Geodetic) -> Result<f64> {
    surfaces.iter().map(|s| of_surface(which, s, geo)).sum()
}

/// The length, metres, of the curve `c`.
fn of_curve(c: &Curve, geo: &Geodetic) -> Result<f64> {
    ok(geo.length(&curve_points(c)?))
}

/// ST_Length, ST_Area or ST_Perimeter of the nonempty `g`, in metres or
/// square metres, none of a value the measure is not of.
///
/// # Errors
///
/// Invalid argument for a coordinate that is no longitude and latitude, and
/// as ST_CurveToLine.
pub(crate) fn measure(which: Exact, g: &Geom, geo: &Geodetic) -> Result<Option<f64>> {
    let tree = from_geom(g)?;
    let surfaces: Vec<Surface> = match (&tree.body, which) {
        (Body::Curve(c), Exact::Length) => return of_curve(c, geo).map(Some),
        (Body::Collection(Collection::MultiCurve(curves)), Exact::Length) => {
            return curves.iter().map(|c| of_curve(c, geo)).sum::<Result<f64>>().map(Some);
        }
        (Body::Collection(Collection::MultiLineString(lines)), Exact::Length) => {
            return lines.iter().map(|l| ok(geo.length(&ring_points(l)))).sum::<Result<f64>>().map(Some);
        }
        (Body::Surface(s), Exact::Area | Exact::Perimeter) => vec![s.clone()],
        (Body::Collection(Collection::MultiSurface(s)), Exact::Area | Exact::Perimeter) => s.clone(),
        (Body::Collection(Collection::MultiPolygon(p)), Exact::Area | Exact::Perimeter) => {
            p.iter().cloned().map(Surface::Polygon).collect()
        }
        (
            Body::Point(_) | Body::Curve(_) | Body::Surface(_) | Body::Solid(_) | Body::Collection(_),
            Exact::Length | Exact::Area | Exact::Perimeter,
        ) => {
            return Ok(None);
        }
    };
    of_surfaces(which, &surfaces, geo).map(Some)
}

/// The points and segments of the linear form of a value.
#[derive(Default)]
struct Pieces {
    points: Vec<Point>,
    segments: Vec<[Point; 2]>,
}

impl Pieces {
    /// The isolated points and the segments of the linear form of `g`.
    fn of(g: &Geom) -> Result<Pieces> {
        let tree = from_geom(&g.linear()?)?;
        let mut out = Pieces::default();
        out.body(&tree.body)?;
        Ok(out)
    }

    /// Adds the path through `p`, a point alone if it has one.
    fn line(&mut self, p: &[Point]) {
        match p {
            [one] => self.points.push(*one),
            many => self.segments.extend(many.windows(2).filter_map(|pair| if let [a, b] = pair { Some([*a, *b]) } else { None })),
        }
    }

    /// Adds the rings of the surface `s`.
    fn surface(&mut self, s: &Surface) -> Result<()> {
        let mut all = Vec::new();
        patches(s, &mut all)?;
        all.iter().flatten().for_each(|ring| self.line(ring));
        Ok(())
    }

    /// Adds the points and segments of `body`.
    fn body(&mut self, body: &Body) -> Result<()> {
        match body {
            Body::Point(p) => self.points.extend(p.iter().map(xy)),
            Body::Curve(c) => self.line(&curve_points(c)?),
            Body::Surface(s) => self.surface(s)?,
            Body::Solid(shells) => shells.iter().try_for_each(|s| self.surface(s))?,
            Body::Collection(c) => self.collection(c)?,
        }
        Ok(())
    }

    /// Adds the points and segments of `collection`.
    fn collection(&mut self, collection: &Collection) -> Result<()> {
        match collection {
            Collection::Geometry(bodies) => bodies.iter().try_for_each(|b| self.body(b))?,
            Collection::MultiPoint(all) => self.points.extend(all.iter().flatten().map(xy)),
            Collection::MultiCurve(curves) => {
                for c in curves {
                    self.line(&curve_points(c)?);
                }
            }
            Collection::MultiLineString(lines) => lines.iter().for_each(|l| self.line(&ring_points(l))),
            Collection::MultiSurface(all) => all.iter().try_for_each(|s| self.surface(s))?,
            Collection::MultiPolygon(all) => all.iter().try_for_each(|p| self.surface(&Surface::Polygon(p.clone())))?,
        }
        Ok(())
    }
}

/// ST_Distance, metres, of two nonempty values that do not meet. It is
/// the least distance between a point or segment of one and one of the
/// other.
///
/// # Errors
///
/// Invalid argument for a coordinate that is no longitude and latitude.
fn distance(first: &Geom, second: &Geom, geo: &Geodetic) -> Result<f64> {
    let (one, two) = (Pieces::of(first)?, Pieces::of(second)?);
    let mut least = f64::INFINITY;
    for p in &one.points {
        for q in &two.points {
            least = least.min(ok(geo.point_point(*p, *q))?);
        }
        for s in &two.segments {
            least = least.min(ok(geo.point_segment(*p, *s))?);
        }
    }
    for s in &one.segments {
        for q in &two.points {
            least = least.min(ok(geo.point_segment(*q, *s))?);
        }
        for t in &two.segments {
            least = least.min(ok(geo.segment_segment(*s, *t))?);
        }
    }
    Ok(least)
}

/// ST_Distance(g, g, unit), the planar engine's `measured` distance of
/// `values` in the unit named [§5.1.41 Description 4]. The unit is looked
/// up in the supplied systems and in those `systems` defines. Of values of
/// a geographic system it is the geodetic distance, zero where the planar
/// engine found them meeting.
///
/// # Errors
///
/// As `distance`, and for an unknown unit or a system the unit form does
/// not take.
pub(crate) fn distance_in(measured: Value, values: (&Value, &Value), unit: &Value, systems: Systems<'_>) -> Result<Value> {
    let (Value::Approx(planar), Value::Char(name)) = (&measured, unit) else { return Ok(measured) };
    let first = Geom::from_value(values.0)?;
    let Some(geo) = of(first.srid, systems)? else {
        return super::units::length_in(*planar, (first.srid, systems), name).map(Value::Approx);
    };
    let metres = if *planar > 0.0_f64 { distance(&first, &Geom::from_value(values.1)?, &geo)? } else { 0.0_f64 };
    super::units::metres_in(metres, name).map(Value::Approx)
}

/// ST_DistanceToPoint, metres from the start of `curve` to the first place it
/// passes within `ON_CURVE_METRES` of `point`.
///
/// # Errors
///
/// The point is not on the curve, 2FF80; otherwise as `coords_of`.
pub(crate) fn distance_to_point(curve: &Curve, point: Point, geo: &Geodetic) -> Result<f64> {
    let points = curve_points(curve)?;
    if let [only] = points.as_slice()
        && ok(geo.point_point(*only, point))? <= ON_CURVE_METRES
    {
        return Ok(0.0_f64);
    }
    let mut before = 0.0_f64;
    for pair in points.windows(2) {
        let [start, end] = pair else { continue };
        if ok(geo.point_segment(point, [*start, *end]))? <= ON_CURVE_METRES {
            return Ok(before + ok(geo.point_point(*start, point))?);
        }
        before += ok(geo.point_point(*start, *end))?;
    }
    Err(spatial(SqlState::SPATIAL_POINT_NOT_ON_CURVE, "§7.1.11", "the curve does not pass through the point"))
}

/// ST_PointAtDistance, the point `distance` metres along `curve`, its z and m
/// interpolated by length. None for an empty curve.
///
/// # Errors
///
/// 2FF02 for a negative or not finite distance, 2FF79 for one longer than
/// the curve; otherwise as `coords_of`.
pub(crate) fn point_at_distance(curve: &Curve, distance: f64, geo: &Geodetic) -> Result<Option<Coord>> {
    if !distance.is_finite() || distance < 0.0_f64 {
        return Err(spatial(SqlState::SPATIAL_INVALID_ARGUMENT, "§7.1.13", "the distance is not a nonnegative number"));
    }
    let coords = coords_of(curve)?;
    let Some(first) = coords.first() else { return Ok(None) };
    if coords.len() == 1 && distance <= 0.0_f64 {
        return Ok(Some(*first));
    }
    let mut rest = distance;
    for pair in coords.windows(2) {
        let [start, end] = pair else { continue };
        let length = ok(geo.point_point(xy(start), xy(end)))?;
        if rest <= length {
            let [x, y] = ok(geo.along(xy(start), xy(end), rest))?;
            let share = if length > 0.0_f64 { rest / length } else { 0.0_f64 };
            let (z, m) = (share.mul_add(end.z - start.z, start.z), share.mul_add(end.m - start.m, start.m));
            return Ok(Some(Coord { x, y, z, m }));
        }
        rest -= length;
    }
    Err(spatial(SqlState::SPATIAL_DISTANCE_LONGER_THAN_CURVE, "§7.1.13", &format!("the curve is {} metres long", distance - rest)))
}
