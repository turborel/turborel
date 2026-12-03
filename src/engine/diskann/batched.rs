//! \[DESIGN\] A Vamana pass inserted in batches on many threads (RULES.md
//! D1569). The paper's build links one point at a time, each search
//! seeing every edge the points before it made. That is one thread's work,
//! the whole of a DiskANN load. The published parallel builds insert many
//! points at once, each node's list under a lock of its own. The
//! deterministic form of them (Manohar et al., "ParlayANN: Scalable and
//! Deterministic Parallel Graph-Based Approximate Nearest Neighbor Search
//! Algorithms", PPoPP 2024) cuts the pass's random order into batches whose
//! sizes double from 1, there up to a 50th of the points and here with no
//! cap (`batches`), and runs each batch in three steps.
//!
//! 1. Each point of the batch is searched for, GreedySearch(s, x, 1, L),
//!    and its out-edges pruned, RobustPrune(x, V, α, R), against the graph
//!    as the batches before it left it. The points are cut into pieces
//!    that the threads of a `Spread` take. Nothing is written, so each
//!    search reads a list under its node's lock as no other thread writes.
//! 2. Each point's out-edges are written.
//! 3. The back edges (j, x) the batch makes are grouped by j. Each group
//!    is a piece's work, which adds them to j's list and prunes it again
//!    if past R, under j's lock alone.
//!
//! No step reads what another piece of the same step writes, and every
//! list and group is in node order. So the graph is the same whatever the
//! threads, one or many, and the batch's sizes and pieces are cut by the
//! points alone.

use std::sync::{Arc, Mutex};

use crate::engine::spread::{Piece, Spread, gather};
use crate::error::Result;
use crate::sync::{lock, write};

use super::Metric;
use super::finite;
use super::prune::{Bound, Candidate, Vectors, robust_prune};
use super::vamana::{Build, Graph, Walk, greedy, row};

#[cfg(test)]
mod tests;

/// \[DESIGN\] The points, or the groups of back edges, a piece takes. A
/// piece of 32 searches is about a millisecond of work, a thousand times
/// what taking a piece costs. A batch of 4,000 points is then 125 pieces,
/// so on four threads the last piece to end leaves the others idle for
/// under a 30th of the batch, and a larger batch for less. A batch of 32
/// points or fewer is one piece, run on one thread, and those are the
/// first six batches alone.
const PIECE: usize = 32;

/// What the pieces of a build share, the points' flat vectors, their
/// metric, the graph, and the walks of the searches not running.
pub(super) struct Points {
    pub(super) data: Arc<Vec<f32>>,
    pub(super) dims: usize,
    pub(super) metric: Arc<dyn Metric>,
    pub(super) graph: Arc<Graph>,
    pub(super) walks: Mutex<Vec<Walk>>,
}

impl Points {
    /// The points' vectors.
    fn vectors(&self) -> Vectors<'_> {
        Vectors { data: &self.data, dims: self.dims }
    }
}

/// \[DESIGN\] The batches of a pass over `n` points, the start and end of
/// each in its order, of sizes 1, 2, 4 and on, the last cut at `n`.
///
/// A batch's points do not see each other's edges. Doubling from 1, a
/// batch is never larger than the points linked before it, plus one, so a
/// search never misses more than about half the graph it would see. The
/// deterministic build cited above caps a batch at a 50th of the points.
/// A sweep of that cap from the whole to a 200th, on 200,000 points of 16
/// dimensions at one thread and eight, found recall at 10 the same at
/// every cap, within a 20th of a percent, and the build fastest with no
/// cap, as each batch has a cost of its own (RULES.md D1569). A cap of half
/// or more never cuts a batch the doubling makes, so there is none.
pub(super) fn batches(n: usize) -> Vec<(usize, usize)> {
    let (mut at, mut size, mut out) = (0_usize, 1_usize, Vec::new());
    while at < n {
        let end = at.saturating_add(size).min(n);
        out.push((at, end));
        at = end;
        size = size.saturating_mul(2);
    }
    out
}

/// One pass of Algorithm 3 at `alpha` over `order`, from the medoid
/// `start`, in batches whose pieces `spread` runs.
///
/// # Errors
///
/// SQLCODE -910 for a distance that is not finite or a lock poisoned, and
/// the spread's.
pub(super) fn pass(points: &Arc<Points>, order: &[u32], (start, alpha, build): (u32, f64, Build), spread: &dyn Spread) -> Result<()> {
    let bound = Bound { alpha, degree: build.degree };
    for (lo, hi) in batches(order.len()) {
        let batch = Arc::new(order.get(lo..hi).unwrap_or_default().to_vec());
        let chosen = searched(points, &batch, (start, bound, build.list), spread)?;
        for (point, kept) in &chosen {
            points.graph.set(*point, kept)?;
        }
        linked(points, &Arc::new(back_edges_of(&chosen)), bound, spread)?;
    }
    Ok(())
}

/// The part of `items` piece `piece` takes.
fn piece_of<T>(items: &[T], piece: usize) -> &[T] {
    let lo = piece.saturating_mul(PIECE);
    items.get(lo..lo.saturating_add(PIECE).min(items.len())).unwrap_or_default()
}

/// Step 1, each point of `batch` and the out-edges it chooses, in the
/// batch's order.
fn searched(points: &Arc<Points>, batch: &Arc<Vec<u32>>, ask: (u32, Bound, usize), spread: &dyn Spread) -> Result<Vec<(u32, Vec<u32>)>> {
    let pieces = batch.len().div_ceil(PIECE);
    let (points, batch) = (Arc::clone(points), Arc::clone(batch));
    let made = gather(spread, pieces, move |piece| search_piece(&points, piece_of(batch.as_slice(), piece), ask))?;
    Ok(made.into_iter().flatten().collect())
}

/// The out-edges each of `these` chooses, searched with a walk not in use.
fn search_piece(points: &Points, these: &[u32], ask: (u32, Bound, usize)) -> Result<Vec<(u32, Vec<u32>)>> {
    let taken = lock(&points.walks)?.pop();
    let mut walk = taken.unwrap_or_else(|| Walk::new(ask.2));
    let chosen = these.iter().map(|&point| Ok((point, chosen(points, point, ask, &mut walk)?))).collect();
    lock(&points.walks)?.push(walk);
    chosen
}

/// The out-edges `point` chooses, RobustPrune(x, V ∪ N_out(x), α, R) of
/// the nodes its greedy search from `start` visits.
fn chosen(points: &Points, point: u32, (start, bound, list): (u32, Bound, usize), walk: &mut Walk) -> Result<Vec<u32>> {
    let (vectors, metric) = (points.vectors(), &*points.metric);
    let x = vectors.row(row(point))?;
    greedy(&points.graph, start, x, (list, vectors, metric), walk)?;
    let mut around = std::mem::take(&mut walk.around);
    points.graph.neighbours(point, &mut around)?;
    let mut candidates = std::mem::take(&mut walk.expanded);
    for &n in &around {
        candidates.push(Candidate { distance: finite(metric.distance(x, vectors.row(row(n))?), "metric")?, id: n, row: row(n) });
    }
    let kept = robust_prune(point, &mut candidates, vectors, bound, metric);
    (walk.expanded, walk.around) = (candidates, around);
    kept
}

/// The back edges of `chosen`, each node j with the points x that chose
/// it, both in node order.
pub(super) fn back_edges_of(chosen: &[(u32, Vec<u32>)]) -> Vec<(u32, Vec<u32>)> {
    let mut pairs: Vec<(u32, u32)> = chosen.iter().flat_map(|(x, kept)| kept.iter().map(move |&j| (j, *x))).collect();
    pairs.sort_unstable();
    pairs.dedup();
    let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
    for (j, x) in pairs {
        match groups.last_mut().filter(|(last, _)| *last == j) {
            Some((_, xs)) => xs.push(x),
            None => groups.push((j, vec![x])),
        }
    }
    groups
}

/// Step 3, the back edges of each group added, the groups cut into pieces
/// that `spread` runs.
fn linked(points: &Arc<Points>, groups: &Arc<Vec<(u32, Vec<u32>)>>, bound: Bound, spread: &dyn Spread) -> Result<()> {
    let pieces = groups.len().div_ceil(PIECE);
    let (points, groups) = (Arc::clone(points), Arc::clone(groups));
    let work: Piece =
        Arc::new(move |piece| piece_of(groups.as_slice(), piece).iter().try_for_each(|(j, xs)| back_edges(&points, *j, xs, bound)));
    spread.each(pieces, work)
}

/// Adds the edge (j, x) for each x of `xs` not there, pruning
/// N_out(j) ∪ `xs` if past R [Algorithm 3], under j's lock alone.
///
/// # Errors
///
/// SQLCODE -910 for a distance that is not finite or j's lock poisoned.
pub(super) fn back_edges(points: &Points, j: u32, xs: &[u32], bound: Bound) -> Result<()> {
    let Some(slot) = points.graph.list(j) else { return Ok(()) };
    let mut list = write(slot)?;
    for &x in xs {
        if !list.contains(&x) {
            list.push(x);
        }
    }
    if list.len() <= bound.degree {
        return Ok(());
    }
    let (vectors, metric) = (points.vectors(), &*points.metric);
    let from = vectors.row(row(j))?;
    let mut candidates = Vec::with_capacity(list.len());
    for &n in list.iter() {
        candidates.push(Candidate { distance: finite(metric.distance(from, vectors.row(row(n))?), "metric")?, id: n, row: row(n) });
    }
    *list = robust_prune(j, &mut candidates, vectors, bound, metric)?;
    Ok(())
}
