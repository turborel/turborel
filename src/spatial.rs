//! \[DESIGN\] Closed Cartesian bounds used to prune spatial searches.
//! Bounds describe where a value may be, not its exact geometry. Touching
//! edges and zero-width bounds intersect, so pruning cannot discard a
//! point or a geometry lying on a query's boundary.

use crate::error::{Code, Result, SqlError};

pub mod curves;
pub mod formats;
pub mod lr;
pub(crate) mod masks;
pub mod network;
pub(crate) mod packed;
pub(crate) mod partition;
pub mod paths;
pub mod planar;
pub(crate) mod routines;
pub mod solids;
pub mod srs;
pub mod topology;
pub(crate) mod window;

/// The two coordinate axes of Cartesian spatial bounds.
pub const DIMENSIONS: usize = 2;

/// A finite, closed rectangle. The constructor rejects NaN, infinity and
/// reversed bounds before they can enter an index. A point has equal
/// lower and upper coordinates; there is no empty-geometry sentinel.
#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

/// Finite coordinates and canonical zeros make bit identity the same as
/// numeric identity. No approximate equality belongs in an index key.
impl PartialEq for Bounds {
    fn eq(&self, other: &Self) -> bool {
        self.lower().map(f64::to_bits) == other.lower().map(f64::to_bits)
            && self.upper().map(f64::to_bits) == other.upper().map(f64::to_bits)
    }
}

impl Eq for Bounds {}

impl Bounds {
    /// The rectangle from `lower` to `upper`, both inclusive, in X/Y order.
    /// Signed zeros have one representation, as SQL compares them equal.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a coordinate is not finite or a lower bound exceeds
    /// its upper bound.
    pub fn new(lower: [f64; DIMENSIONS], upper: [f64; DIMENSIONS]) -> Result<Bounds> {
        Bounds::checked(lower, upper).ok_or_else(|| unfit(lower, upper))
    }

    /// \[DESIGN\] (RULES.md D2893) The rectangle `new` makes, or none
    /// where `new` fails. A reader of many stored rectangles, an R-tree's
    /// node, checks each by it, so the rectangle stays in registers on its
    /// way into the reader's list and no error is built on the path.
    #[inline]
    #[must_use]
    pub(crate) fn checked(lower: [f64; DIMENSIONS], upper: [f64; DIMENSIONS]) -> Option<Bounds> {
        if !lower.iter().chain(&upper).all(|v| v.is_finite()) {
            return None;
        }
        let [min_x, min_y] = lower.map(|v| v + 0.0_f64);
        let [max_x, max_y] = upper.map(|v| v + 0.0_f64);
        if min_x > max_x || min_y > max_y {
            return None;
        }
        Some(Bounds { min_x, min_y, max_x, max_y })
    }

    /// The degenerate rectangle at `coordinates`.
    ///
    /// # Errors
    ///
    /// As [`Bounds::new`].
    pub fn point(coordinates: [f64; DIMENSIONS]) -> Result<Bounds> {
        Bounds::new(coordinates, coordinates)
    }

    /// The lower X and Y coordinates.
    pub fn lower(self) -> [f64; DIMENSIONS] {
        [self.min_x, self.min_y]
    }

    /// The upper X and Y coordinates.
    pub fn upper(self) -> [f64; DIMENSIONS] {
        [self.max_x, self.max_y]
    }

    /// Whether the closed rectangles have any point in common.
    pub fn intersects(self, other: Bounds) -> bool {
        self.min_x <= other.max_x && other.min_x <= self.max_x && self.min_y <= other.max_y && other.min_y <= self.max_y
    }

    /// Whether every point of `other` is inside or on this rectangle.
    /// This is rectangle containment, not a geometry's topological
    /// `ST_Contains` relationship.
    pub fn contains(self, other: Bounds) -> bool {
        self.min_x <= other.min_x && self.max_x >= other.max_x && self.min_y <= other.min_y && self.max_y >= other.max_y
    }

    /// The smallest rectangle enclosing both rectangles. It is safe to
    /// publish this before inserting a child, because enlargement only
    /// adds candidates.
    #[must_use]
    pub fn union(self, other: Bounds) -> Bounds {
        Bounds {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    /// Their common rectangle, including an edge or point, or none if
    /// they are disjoint.
    pub fn intersection(self, other: Bounds) -> Option<Bounds> {
        self.intersects(other).then(|| Bounds {
            min_x: self.min_x.max(other.min_x),
            min_y: self.min_y.max(other.min_y),
            max_x: self.max_x.min(other.max_x),
            max_y: self.max_y.min(other.max_y),
        })
    }

    /// The Euclidean distance between the rectangles, in coordinate
    /// units. A distance beyond the finite range of `f64` is infinity.
    pub fn distance(self, other: Bounds) -> f64 {
        let x = (self.min_x - other.max_x).max(other.min_x - self.max_x).max(0.0_f64);
        let y = (self.min_y - other.max_y).max(other.min_y - self.max_y).max(0.0_f64);
        x.hypot(y)
    }

    /// A lower bound on Euclidean distance, for best-first traversal.
    /// Enlarging either rectangle cannot increase it. Each positive
    /// operation rounds down. Overflowing squares saturate, weakening the
    /// Euclidean term while the largest axis gap remains a lower bound.
    pub fn distance_lower_bound(self, other: Bounds) -> f64 {
        let x = down((self.min_x - other.max_x).max(other.min_x - self.max_x));
        let y = down((self.min_y - other.max_y).max(other.min_y - self.max_y));
        let squared = down(down(x * x) + down(y * y));
        down(squared.sqrt()).max(x).max(y)
    }

    /// An upper bound on the Euclidean distance between a point of one
    /// rectangle and a point of the other, for farthest-first traversal
    /// (RULES.md D135). Shrinking either rectangle cannot increase it. The
    /// spans round up and the result is widened by a relative slack far
    /// above the roundings a computed distance of points within them
    /// carries; spans past the finite range give infinity.
    pub fn distance_upper_bound(self, other: Bounds) -> f64 {
        let x = up((self.max_x - other.min_x).max(other.max_x - self.min_x));
        let y = up((self.max_y - other.min_y).max(other.max_y - self.min_y));
        up(up(x.hypot(y)) * (1.0_f64 + UPPER_SLACK))
    }
}

/// The relative room `distance_upper_bound` adds above its rounded value.
const UPPER_SLACK: f64 = 1.0e-9;

/// The next representable value above a nonnegative one.
fn up(value: f64) -> f64 {
    value.max(0.0_f64).next_up()
}

/// The preceding representable nonnegative value; overflow becomes the
/// largest finite value, which is still a lower bound on a larger result.
fn down(value: f64) -> f64 {
    value.next_down().max(0.0_f64)
}

/// Why `Bounds::new` refused the rectangle from `lower` to `upper`, which
/// `Bounds::checked` refused, built out of line as errors are (RULES.md
/// D2880).
#[cold]
#[inline(never)]
fn unfit(lower: [f64; DIMENSIONS], upper: [f64; DIMENSIONS]) -> SqlError {
    if lower.iter().chain(&upper).all(|v| v.is_finite()) {
        SqlError::new(Code::Api, "[DESIGN] a spatial lower bound exceeds its upper bound")
    } else {
        SqlError::new(Code::Api, "[DESIGN] spatial bounds need finite coordinates")
    }
}

#[cfg(test)]
mod tests;
