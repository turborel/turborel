//! \[DESIGN\] (RULES.md D3930) Covering radii, the pruning of a metric
//! ball tree (Uhlmann 1991, "Satisfying general proximity/similarity
//! queries with metric trees"). Each list keeps the greatest distance
//! from its centroid to any entry it holds, live or not. An insert grows
//! it, a remove leaves it, which stays a bound, and training writes the
//! lists anew and so measures it anew. Opening measures it as it reads
//! every list, so no page holds it.
//!
//! Where the metric meets the triangle inequality, no entry of a list of
//! centroid c and radius R lies nearer a query q than d(q, c) − R. A
//! search within radius r then reads only the lists where d(q, c) − R ≤ r,
//! nearest centroid first, and every row within r lies in one of them.
//! A metric whose square roots meet it, EUCLIDEAN_SQUARED or COSINE, is
//! bounded on the roots. Each distance is widened by its rounding first,
//! so the bound never rules out a list a rounded distance would have kept.
//! A metric that meets no triangle, DOT or one that promises none, bounds
//! nothing, and a search within a radius reads the lists it is given.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::{Acquire, Release};

use super::{Inner, Shape};
use crate::disk::pager::PageId;
use crate::engine::hnsw::{Ball, Metric};

/// \[DESIGN\] How many times over the rounding of a sum of n terms in
/// `f32`, n·u (Higham, "Accuracy and Stability of Numerical Algorithms",
/// 2002, §3.1), a distance is taken to carry. It covers the products, a
/// square root or quotient, and a kernel summing in another order than
/// the one that measured the radius.
const ROUNDINGS: f64 = 4.0;

/// What a search within a radius reads of the lists its covering radii
/// leave open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Every one, so it finds every row within the radius.
    All,
    /// At most this many, nearest first, as a query's own probes ask.
    Lists(usize),
    /// This percentage of them, rounded up, nearest first, as a query's
    /// own accuracy below 100 asks.
    Share(u8),
}

impl Shape {
    /// Gives it a list of first page `head` each, each of no radius yet.
    pub(super) fn headed(&mut self, heads: Vec<PageId>) {
        self.radii = heads.iter().map(|_| AtomicU32::new(0)).collect();
        self.heads = heads;
    }

    /// Grows list `at`'s covering radius to `reach` if that is farther.
    /// Distances never below 0 order as their bits do.
    pub(super) fn cover(&self, at: usize, reach: f32) {
        let bits = if reach > 0.0_f32 { reach.to_bits() } else { 0 };
        if let Some(radius) = self.radii.get(at) {
            radius.fetch_max(bits, Release);
        }
    }

    /// List `at`'s covering radius, infinite for a list it has none of.
    pub(super) fn radius(&self, at: usize) -> f32 {
        self.radii.get(at).map_or(f32::INFINITY, |r| f32::from_bits(r.load(Acquire)))
    }

    /// The distance of `stored` from list `at`'s centroid, of a trained
    /// state whose metric bounds; else 0, as nothing reads it.
    pub(super) fn reach(&self, metric: &Metric, at: usize, stored: &[f32]) -> f32 {
        if metric.ball() == Ball::Unbounded {
            return 0.0_f32;
        }
        let dims = stored.len();
        let from = at.saturating_mul(dims);
        self.centroids.get(from..from.saturating_add(dims)).map_or(0.0_f32, |c| metric.distance(stored, c))
    }
}

impl Inner {
    /// The places in `order`, `shape`'s lists by their centroids' distance
    /// from the query, of the lists a search within `radius` reads as
    /// `reach` asks. Of a metric that bounds nothing, or before training,
    /// they are the first `probes`.
    pub(super) fn reached(&self, shape: &Shape, order: &[(f32, usize)], (radius, reach): (f32, Reach), probes: usize) -> Vec<usize> {
        if self.metric.ball() == Ball::Unbounded || shape.centroids.is_empty() {
            return (0..probes.min(order.len())).collect();
        }
        let open: Vec<usize> = (0..order.len()).filter(|n| order.get(*n).is_some_and(|o| self.open(shape, *o, radius))).collect();
        let take = match reach {
            Reach::All => open.len(),
            Reach::Lists(lists) => lists.max(1),
            Reach::Share(percent) => open.len().saturating_mul(usize::from(percent.min(100))).div_ceil(100).max(1),
        };
        open.into_iter().take(take).collect()
    }

    /// Whether list `at`, of centroid `centre` away from the query, may
    /// hold a row within `radius` of it. Every list may, of a metric that
    /// bounds nothing or before training.
    pub(super) fn open(&self, shape: &Shape, (centre, at): (f32, usize), radius: f32) -> bool {
        if shape.centroids.is_empty() {
            return true;
        }
        may_hold(self.metric.ball(), (centre, shape.radius(at), radius), rounding(self.dims))
    }
}

/// The share of a distance of `dims` terms its rounding may come to,
/// `ROUNDINGS` times n·u, u half of `f32::EPSILON`.
pub(super) fn rounding(dims: usize) -> f64 {
    let n = f64::from(u32::try_from(dims).unwrap_or(u32::MAX));
    ROUNDINGS * n * f64::from(f32::EPSILON) / 2.0_f64
}

/// Whether a ball of radius `covering` about a centre `centre` from the
/// query may hold a point within `radius` of it, by `ball`'s triangle
/// inequality, each distance widened by the share `rounding`. COSINE's
/// rounding is in whole units too. A distance not finite rules nothing out.
pub(super) fn may_hold(ball: Ball, (centre, covering, radius): (f32, f32, f32), rounding: f64) -> bool {
    let [centre, covering, radius] = [centre, covering, radius].map(f64::from);
    if !(centre.is_finite() && covering.is_finite() && radius.is_finite()) {
        return true;
    }
    let whole = if ball == Ball::Chord { rounding } else { 0.0_f64 };
    let near = (centre * (1.0_f64 - rounding) - whole).max(0.0_f64);
    let far = |d: f64| d.max(0.0_f64) * (1.0_f64 + rounding) + whole;
    match ball {
        Ball::Unbounded => true,
        Ball::Distance => near <= far(covering) + far(radius),
        Ball::Root | Ball::Chord => near.sqrt() <= far(covering).sqrt() + far(radius).sqrt(),
    }
}
