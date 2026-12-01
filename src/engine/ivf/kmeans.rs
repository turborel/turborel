//! \[DESIGN\] Seeded k-means for IVF's centroids.
//! vector_standard §10.4 asks for "centroids from k-means++ on a sample".
//! Seeding is k-means++ (Arthur and Vassilvitskii, "k-means++: The
//! Advantages of Careful Seeding", SODA 2007). Lloyd's iterations follow.
//! Each moves every point to its nearest centre by the index's metric, and
//! each centre to its points' mean. A centre left with no point takes the
//! point farthest from its own centre, so every list stays in use.
//!
//! The distances are nearly all the work, a point's to each centre in
//! Lloyd's steps and to each centre chosen as k-means++ seeds. They are
//! measured in pieces run by a `Spread` (RULES.md D1569), each piece a run
//! of points, and gathered in point order. A point's distances depend on it
//! and the centres alone, so the pieces change nothing measured. The sums
//! of the means and of the seeds' weights are added on the calling thread
//! in point order, so the centres are the same at any degree.

use std::sync::Arc;

use crate::engine::hnsw::Metric;
use crate::engine::hnsw::random::Rng;
use crate::engine::spread::{Spread, gather};
use crate::error::Result;

/// \[DESIGN\] Lloyd's iterations. Past ten, IVF's recall gains little,
/// as the lists' boundaries move by few points.
pub const ITERATIONS: usize = 10;

/// \[DESIGN\] (RULES.md D1569) The distances a piece of a pass measures, about.
/// A piece is to be long beside what taking it costs, a morsel's atomic
/// step and the landing of its result, a few microseconds, and short
/// enough that a pass cuts into many. A distance of 16 dimensions costs
/// about 12 ns, as a whole load of 200,000 vectors in 447 lists measures
/// about 580 million in 6.6 s. So 16,384 of them take about 0.2 ms, a hundred
/// times the cost of taking the piece. A seeding round of 100,000 points,
/// one distance each, is then 7 pieces, and a Lloyd's step of 447 centres
/// is 2,700, so every worker has pieces to the end of each pass. Wider
/// vectors make each piece longer, never shorter. The pieces are cut by
/// the points and centres alone, never by the threads. A sweep of 4,096,
/// 16,384 and 65,536 over a whole load of 200,000 vectors of 16
/// dimensions on four threads found its time within 1 percent at each, so
/// the middle one is kept.
pub const PIECE_DISTANCES: usize = 1 << 14;

/// The index of the centre of `centres`, `dims` each, nearest `v`, and
/// its distance.
pub fn nearest(metric: &Metric, centres: &[f32], dims: usize, v: &[f32]) -> (usize, f32) {
    let mut best = (0_usize, f32::INFINITY);
    for (at, c) in centres.chunks_exact(dims).enumerate() {
        let d = metric.distance(v, c);
        if d < best.1 {
            best = (at, d);
        }
    }
    best
}

/// `each` of every point of `points`, `dims` each, in point order, each
/// point measuring about `measures` distances. The points are cut into
/// pieces of about `PIECE_DISTANCES` distances, run by `spread`.
///
/// # Errors
///
/// As `Spread::each`.
pub fn per_point<T, F>(spread: &dyn Spread, (points, dims): (&Arc<Vec<f32>>, usize), measures: usize, each: F) -> Result<Vec<T>>
where
    T: Send + 'static,
    F: Fn(&[f32]) -> T + Send + Sync + 'static,
{
    let dims = dims.max(1);
    let n = points.len().checked_div(dims).unwrap_or(0);
    let step = PIECE_DISTANCES.checked_div(measures.max(1)).unwrap_or(1).max(1);
    let points = Arc::clone(points);
    let made = gather(spread, n.div_ceil(step), move |piece| {
        let from = piece.saturating_mul(step).saturating_mul(dims);
        let to = piece.saturating_add(1).saturating_mul(step).saturating_mul(dims).min(points.len());
        Ok(points.get(from..to).unwrap_or_default().chunks_exact(dims).map(&each).collect::<Vec<T>>())
    })?;
    Ok(made.into_iter().flatten().collect())
}

/// `k` centres of `sample`'s vectors of `dims`, by k-means++ then
/// `ITERATIONS` of Lloyd's, seeded by `seed`, the distances measured by
/// `spread`. It gives fewer if the sample holds fewer than `k` points.
///
/// # Errors
///
/// As `Spread::each`.
pub fn train(metric: &Metric, sample: &Arc<Vec<f32>>, (dims, k): (usize, usize), seed: u64, spread: &dyn Spread) -> Result<Vec<f32>> {
    let n = sample.len().checked_div(dims).unwrap_or(0);
    let k = k.min(n);
    if k == 0 {
        return Ok(Vec::new());
    }
    let mut rng = Rng::new(seed);
    let mut centres = seeded(metric, (sample, spread), (dims, k), &mut rng)?;
    let mut assigned = vec![0_usize; n];
    for _ in 0..ITERATIONS {
        let (m, c) = (metric.clone(), Arc::new(centres.clone()));
        let now = per_point(spread, (sample, dims), k, move |v| nearest(&m, &c, dims, v).0)?;
        let moved = now != assigned;
        assigned = now;
        centres = means(sample, (&centres, dims), &assigned, metric);
        if !moved {
            break;
        }
    }
    Ok(centres)
}

/// The distance, not below 0, of each point of `sample` from `centre`,
/// measured by `spread`.
///
/// # Errors
///
/// As `Spread::each`.
fn from_centre(metric: &Metric, (sample, spread): (&Arc<Vec<f32>>, &dyn Spread), centre: &[f32]) -> Result<Vec<f64>> {
    let (m, c) = (metric.clone(), centre.to_vec());
    per_point(spread, (sample, c.len()), 1, move |v| f64::from(m.distance(v, &c).max(0.0)))
}

/// k-means++ seeding. The first centre is drawn uniformly, and each next
/// one with probability in proportion to its distance from the nearest
/// centre chosen.
///
/// # Errors
///
/// As `Spread::each`.
fn seeded(metric: &Metric, (sample, spread): (&Arc<Vec<f32>>, &dyn Spread), (dims, k): (usize, usize), rng: &mut Rng) -> Result<Vec<f32>> {
    let n = sample.len().checked_div(dims).unwrap_or(0);
    let point = |at: usize| sample.get(at.saturating_mul(dims)..at.saturating_add(1).saturating_mul(dims)).unwrap_or_default();
    let mut centres = Vec::with_capacity(k.saturating_mul(dims));
    centres.extend_from_slice(point(rng.below(n)));
    let mut near = from_centre(metric, (sample, spread), &centres)?;
    while centres.len() < k.saturating_mul(dims) {
        let total: f64 = near.iter().filter(|d| d.is_finite()).sum();
        let mut target = rng.unit() * total;
        let mut pick = rng.below(n);
        if total > 0.0_f64 {
            for (at, d) in near.iter().enumerate().filter(|(_, d)| d.is_finite()) {
                target -= d;
                pick = at;
                if target <= 0.0_f64 {
                    break;
                }
            }
        }
        let start = centres.len();
        centres.extend_from_slice(point(pick));
        let chosen = from_centre(metric, (sample, spread), centres.get(start..).unwrap_or_default())?;
        near.iter_mut().zip(chosen).for_each(|(d, c)| *d = d.min(c));
    }
    Ok(centres)
}

/// Moves each centre to its points' mean. A centre with no point takes the
/// point farthest from its own centre. Sums are `f32`s. A sample is at most
/// `SAMPLE_MOST` points, so counts are exact and means lose only rounding.
fn means(sample: &[f32], (centres, dims): (&[f32], usize), assigned: &[usize], metric: &Metric) -> Vec<f32> {
    let k = centres.len().checked_div(dims).unwrap_or(0);
    let mut sums = vec![0.0_f32; centres.len()];
    let mut counts = vec![0.0_f32; k];
    for (v, a) in sample.chunks_exact(dims).zip(assigned) {
        if let Some(count) = counts.get_mut(*a) {
            *count += 1.0;
        }
        let sum = sums.get_mut(a.saturating_mul(dims)..a.saturating_add(1).saturating_mul(dims)).unwrap_or_default();
        sum.iter_mut().zip(v).for_each(|(s, x)| *s += x);
    }
    let mut taken = vec![false; assigned.len()];
    for (at, count) in counts.iter().enumerate() {
        let span = at.saturating_mul(dims)..at.saturating_add(1).saturating_mul(dims);
        let sum = sums.get_mut(span).unwrap_or_default();
        if *count > 0.0 {
            for s in sum.iter_mut() {
                *s /= count;
            }
        } else if let Some(far) = farthest(sample, (centres, dims), assigned, (metric, &mut taken)) {
            sum.iter_mut().zip(far).for_each(|(s, f)| *s = *f);
        }
    }
    sums
}

/// The point farthest from its centre not taken yet, now taken.
fn farthest<'a>(
    sample: &'a [f32],
    (centres, dims): (&[f32], usize),
    assigned: &[usize],
    (metric, taken): (&Metric, &mut [bool]),
) -> Option<&'a [f32]> {
    let mut best: Option<(usize, f32)> = None;
    for (at, (v, a)) in sample.chunks_exact(dims).zip(assigned).enumerate() {
        if taken.get(at).copied().unwrap_or(true) {
            continue;
        }
        let centre = centres.get(a.saturating_mul(dims)..a.saturating_add(1).saturating_mul(dims)).unwrap_or_default();
        let d = metric.distance(v, centre);
        if best.is_none_or(|(_, b)| d > b) {
            best = Some((at, d));
        }
    }
    let (at, _) = best?;
    if let Some(t) = taken.get_mut(at) {
        *t = true;
    }
    sample.get(at.saturating_mul(dims)..at.saturating_add(1).saturating_mul(dims))
}

#[cfg(test)]
mod tests;
