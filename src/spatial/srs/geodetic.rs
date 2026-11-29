//! The geodetic measures of a `<geographic cs>`, ISO/IEC 13249-3:2016
//! (DIS, SC32 N2593) §5.1.41, §7.1.2, §8.1.2 and §8.1.4. A geographic
//! system's coordinates are angles on its ellipsoid, so its lengths,
//! distances and areas are those of the ellipsoid's geodesics (§3.1.4 d).
//! They are Karney's (`geodesic`, RULES.md D122), in metres and square
//! metres. A segment between two stored points is the shortest geodesic
//! between them.
//!
//! Stored coordinates are read by the system's AXIS items and its angular
//! unit into longitude and latitude in degrees. The prime meridian moves
//! every longitude alike, so no measure depends on it.

use super::ellipsoid::Ellipsoid;
use super::fault::{Fault, Outcome};
use super::geodesic::Geodesic;
use super::model::CoordinateSystem;
use super::transform::{Axes, axes};

/// A latitude beyond this many degrees is not on the ellipsoid.
const RIGHT_ANGLE: f64 = 90.0;
/// \[DESIGN\] Degrees past a pole a latitude may read and still be the
/// pole. An angular unit's factor is rounded, so 90 stored degrees can
/// read a few units in the last place past 90.
const POLE_SLACK: f64 = 1.0e-9;

/// A geographic system prepared for its geodetic measures.
#[derive(Clone, Debug, PartialEq)]
pub struct Geodetic {
    geodesic: Geodesic,
    /// Radians per angular unit.
    angular: f64,
    axes: Axes,
}

impl Geodetic {
    /// The measures of `system`, none if it is not geographic.
    ///
    /// # Errors
    ///
    /// A fault if its ellipsoid or its axes are invalid.
    pub fn of(system: &CoordinateSystem) -> Outcome<Option<Geodetic>> {
        let CoordinateSystem::Geographic(cs) = system else { return Ok(None) };
        let spheroid = &cs.datum.spheroid;
        let ellipsoid = Ellipsoid::new(spheroid.semi_major, spheroid.inverse_flattening)?;
        Ok(Some(Geodetic { geodesic: Geodesic::new(&ellipsoid), angular: cs.angular_unit.factor, axes: axes(&cs.axes)? }))
    }

    /// The longitude and latitude, degrees, of the stored point `p`.
    ///
    /// # Errors
    ///
    /// A fault if it is not finite or its latitude is beyond a pole. One
    /// within `POLE_SLACK` of a pole is the pole.
    pub fn lon_lat(&self, p: [f64; 2]) -> Outcome<[f64; 2]> {
        let [x, y] = p;
        let (east, north) = if self.axes.swap { (y, x) } else { (x, y) };
        let [east_sign, north_sign, _] = self.axes.signs;
        let lon = (east * east_sign * self.angular).to_degrees();
        let lat = (north * north_sign * self.angular).to_degrees();
        if !(lon.is_finite() && lat.is_finite() && lat.abs() <= RIGHT_ANGLE + POLE_SLACK) {
            return Err(Fault::argument(format!("[DESIGN] ({x}, {y}) is no longitude and latitude of its geographic system")));
        }
        Ok([lon, lat.clamp(-RIGHT_ANGLE, RIGHT_ANGLE)])
    }

    /// The stored point of longitude `lon` and latitude `lat`, degrees.
    fn stored(&self, lon: f64, lat: f64) -> [f64; 2] {
        let [east_sign, north_sign, _] = self.axes.signs;
        let east = lon.to_radians() / self.angular * east_sign;
        let north = lat.to_radians() / self.angular * north_sign;
        if self.axes.swap { [north, east] } else { [east, north] }
    }

    /// The points `points` as longitudes and latitudes.
    fn all(&self, points: &[[f64; 2]]) -> Outcome<Vec<[f64; 2]>> {
        points.iter().map(|p| self.lon_lat(*p)).collect()
    }

    /// The length, metres, of the path through the stored `points`.
    ///
    /// # Errors
    ///
    /// As `lon_lat`.
    pub fn length(&self, points: &[[f64; 2]]) -> Outcome<f64> {
        Ok(self.geodesic.length(&self.all(points)?))
    }

    /// The perimeter, metres, and the area, square metres, of the ring
    /// through the stored `ring`. The area has no sign.
    ///
    /// # Errors
    ///
    /// As `lon_lat`.
    pub fn ring(&self, ring: &[[f64; 2]]) -> Outcome<(f64, f64)> {
        let (perimeter, area) = self.geodesic.polygon(&self.all(ring)?);
        Ok((perimeter, area.abs()))
    }

    /// The distance, metres, between the stored points `a` and `b`.
    ///
    /// # Errors
    ///
    /// As `lon_lat`.
    pub fn point_point(&self, a: [f64; 2], b: [f64; 2]) -> Outcome<f64> {
        let ([lon1, lat1], [lon2, lat2]) = (self.lon_lat(a)?, self.lon_lat(b)?);
        Ok(self.geodesic.inverse(lon1, lat1, lon2, lat2).distance)
    }

    /// The least distance, metres, from the stored point `p` to the
    /// segment from `a` to `b`.
    ///
    /// # Errors
    ///
    /// As `lon_lat`.
    pub fn point_segment(&self, p: [f64; 2], [a, b]: [[f64; 2]; 2]) -> Outcome<f64> {
        Ok(self.geodesic.point_segment(self.lon_lat(p)?, self.lon_lat(a)?, self.lon_lat(b)?))
    }

    /// The least distance, metres, between the stored segments `first` and
    /// `second`.
    ///
    /// # Errors
    ///
    /// As `lon_lat`.
    pub fn segment_segment(&self, [a, b]: [[f64; 2]; 2], [c, d]: [[f64; 2]; 2]) -> Outcome<f64> {
        let first = [self.lon_lat(a)?, self.lon_lat(b)?];
        Ok(self.geodesic.segment_segment(first, [self.lon_lat(c)?, self.lon_lat(d)?]))
    }

    /// The stored point `s` metres along the geodesic from `a` toward `b`.
    ///
    /// # Errors
    ///
    /// As `lon_lat`.
    pub fn along(&self, a: [f64; 2], b: [f64; 2], s: f64) -> Outcome<[f64; 2]> {
        let ([lon1, lat1], [lon2, lat2]) = (self.lon_lat(a)?, self.lon_lat(b)?);
        let azimuth = self.geodesic.inverse(lon1, lat1, lon2, lat2).azimuth1;
        let [lon, lat, _] = self.geodesic.direct(lon1, lat1, azimuth, s);
        Ok(self.stored(lon, lat))
    }
}
