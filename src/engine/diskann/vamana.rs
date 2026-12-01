//! \[DESIGN\] The Vamana indexing algorithm in memory [DiskANN, NeurIPS
//! 2019 Algorithm 3]. It starts from a random R-regular graph and the
//! medoid s. For each point x in a random order, GreedySearch(s, x, 1, L)
//! gives the visited set V, and RobustPrune(x, V, α, R) gives x's
//! out-edges. Each new neighbour j gains the back edge to x, pruned again
//! if past R. There are two passes, "the first pass with α = 1, and the
//! second with a user-defined α ≥ 1" [§2.3]. It builds a whole index that
//! fits memory, and each cluster of the merged build.
//!
//! The points of a pass are inserted in batches, each batch's on the
//! threads of a `Spread` (`batched.rs`, RULES.md D1569). Each node's list
//! has a lock of its own, so a search reads a list under its node's lock,
//! and a back edge is added, and its list pruned, under the lock of the
//! one node it changes.
//!
//! The medoid is taken as the point nearest the centroid, as the exact
//! medoid costs a pass of n² distances.

use std::sync::{Arc, Mutex, RwLock};

use crate::engine::spread::Spread;
use crate::error::Result;
use crate::sync::{read, write};

use super::Metric;
use super::batched::{self, Points};
use super::finite;
use super::frontier::{Entry, Frontier, Visited};
use super::meta::NO_NODE;
use super::node::corrupt;
use super::prune::{Candidate, Vectors};
use super::random::Random;

/// An adjacency list of bounded degree, each node's under a lock of its
/// own.
pub(super) struct Graph {
    pub(super) degree: usize,
    lists: Vec<RwLock<Vec<u32>>>,
}

impl Graph {
    /// A graph of `n` nodes and no edges.
    pub(super) fn new(n: usize, degree: usize) -> Graph {
        Graph { degree, lists: (0..n).map(|_| RwLock::new(Vec::new())).collect() }
    }

    /// The out-neighbours of `id`, copied into `out` under its lock.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned.
    pub(super) fn neighbours(&self, id: u32, out: &mut Vec<u32>) -> Result<()> {
        out.clear();
        if let Some(list) = self.lists.get(row(id)) {
            out.extend_from_slice(&read(list)?);
        }
        Ok(())
    }

    /// Makes `list` (at most `degree`) the out-neighbours of `id`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned.
    pub(super) fn set(&self, id: u32, list: &[u32]) -> Result<()> {
        let kept = list.get(..self.degree).unwrap_or(list);
        if let Some(slot) = self.lists.get(row(id)) {
            let mut held = write(slot)?;
            held.clear();
            held.extend_from_slice(kept);
        }
        Ok(())
    }

    /// The lock of node `id`'s list, if there is such a node.
    pub(super) fn list(&self, id: u32) -> Option<&RwLock<Vec<u32>>> {
        self.lists.get(row(id))
    }

    /// The nodes.
    pub(super) fn len(&self) -> usize {
        self.lists.len()
    }
}

/// What a build is asked for.
#[derive(Debug, Clone, Copy)]
pub(super) struct Build {
    pub(super) list: usize,
    pub(super) alpha: f64,
    pub(super) passes: u8,
    pub(super) degree: usize,
    pub(super) seed: u64,
}

/// A Vamana graph of `points`, flat vectors and their dimensions, and its
/// medoid (`NO_NODE` if empty), its batches' pieces run by `spread`. The
/// graph is the same whatever the threads `spread` has.
///
/// # Errors
///
/// SQLCODE -910 for a distance that is not finite, and the pieces' errors.
pub(super) fn build(
    points: (Arc<Vec<f32>>, usize),
    build: Build,
    metric: &Arc<dyn Metric>,
    spread: &dyn Spread,
) -> Result<(Arc<Graph>, u32)> {
    let (data, dims) = points;
    let n = data.len().checked_div(dims).unwrap_or(0);
    let graph = Arc::new(Graph::new(n, build.degree));
    if n == 0 {
        return Ok((graph, NO_NODE));
    }
    let medoid = medoid(Vectors { data: &data, dims }, n, &**metric)?;
    let mut random = Random::new(build.seed);
    random_graph(&graph, &mut random)?;
    let mut order: Vec<u32> = (0..u32::try_from(n).unwrap_or(u32::MAX)).collect();
    random.shuffle(&mut order);
    let alphas: &[f64] = if build.passes >= 2 { &[1.0, build.alpha] } else { &[build.alpha] };
    let points = Arc::new(Points { data, dims, metric: Arc::clone(metric), graph: Arc::clone(&graph), walks: Mutex::new(Vec::new()) });
    for &alpha in alphas {
        batched::pass(&points, &order, (medoid, alpha, build), spread)?;
    }
    Ok((graph, medoid))
}

/// A greedy search's reusable state.
pub(super) struct Walk {
    visited: Visited,
    frontier: Frontier,
    /// The visited set V, with distances to the query.
    pub(super) expanded: Vec<Candidate>,
    batch: Vec<Entry>,
    /// A list copied out of the graph.
    pub(super) around: Vec<u32>,
}

impl Walk {
    /// A walk of candidate lists of `list`.
    pub(super) fn new(list: usize) -> Walk {
        Walk { visited: Visited::new(), frontier: Frontier::new(list), expanded: Vec::new(), batch: Vec::new(), around: Vec::new() }
    }
}

/// GreedySearch(s, x, 1, L) [Algorithm 1]. Fills `walk.expanded` with V.
///
/// # Errors
///
/// SQLCODE -910 for a distance that is not finite or a list's lock
/// poisoned.
pub(super) fn greedy(
    graph: &Graph,
    start: u32,
    x: &[f32],
    (list, vectors, metric): (usize, Vectors<'_>, &dyn Metric),
    walk: &mut Walk,
) -> Result<()> {
    walk.visited.start(graph.len(), None)?;
    walk.frontier.reset(list);
    walk.expanded.clear();
    walk.visited.visit(start);
    walk.frontier.add(finite(metric.distance(x, vectors.row(row(start))?), "metric")?, start);
    loop {
        walk.frontier.take(1, &mut walk.batch);
        let Some(&Entry { distance, id: p, .. }) = walk.batch.first() else { return Ok(()) };
        walk.expanded.push(Candidate { distance, id: p, row: row(p) });
        let mut around = std::mem::take(&mut walk.around);
        graph.neighbours(p, &mut around)?;
        let expanded = if metric.batches() {
            expand_batched((&around, x), (vectors, metric), walk)
        } else {
            expand((&around, x), (vectors, metric), walk)
        };
        walk.around = around;
        expanded?;
    }
}

/// Adds to the frontier the neighbours `around` not yet visited, measured
/// from `x` one at a time.
fn expand((around, x): (&[u32], &[f32]), (vectors, metric): (Vectors<'_>, &dyn Metric), walk: &mut Walk) -> Result<()> {
    for &n in around {
        if walk.visited.visit(n) {
            let d = finite(metric.distance(x, vectors.row(row(n))?), "metric")?;
            walk.frontier.add(d, n);
        }
    }
    Ok(())
}

/// Adds to the frontier the neighbours `around` not yet visited, measured
/// from `x` in one call of `metric` (`Metric::distances`).
fn expand_batched((around, x): (&[u32], &[f32]), (vectors, metric): (Vectors<'_>, &dyn Metric), walk: &mut Walk) -> Result<()> {
    let fresh: Vec<u32> = around.iter().copied().filter(|&n| walk.visited.visit(n)).collect();
    let rows = fresh.iter().map(|&n| vectors.row(row(n))).collect::<Result<Vec<_>>>()?;
    for (n, d) in fresh.into_iter().zip(metric.distances(x, &rows)) {
        walk.frontier.add(finite(d, "metric")?, n);
    }
    Ok(())
}

/// Each node's R random distinct out-neighbours, or every other node if
/// there are no more than R others [Algorithm 3, "a random R-regular
/// directed graph"].
///
/// # Errors
///
/// SQLCODE -910 if a list's lock is poisoned.
fn random_graph(graph: &Graph, random: &mut Random) -> Result<()> {
    let n = graph.len();
    let mut list = Vec::with_capacity(graph.degree);
    for id in 0..n {
        list.clear();
        if n.saturating_sub(1) <= graph.degree {
            list.extend((0..n).filter(|&o| o != id).filter_map(|o| u32::try_from(o).ok()));
        } else {
            while list.len() < graph.degree {
                let pick = random.below(n);
                let pick32 = u32::try_from(pick).unwrap_or(0);
                if pick != id && !list.contains(&pick32) {
                    list.push(pick32);
                }
            }
        }
        graph.set(u32::try_from(id).unwrap_or(0), &list)?;
    }
    Ok(())
}

/// The point nearest the centroid of `n` vectors.
pub(super) fn medoid(vectors: Vectors<'_>, n: usize, metric: &dyn Metric) -> Result<u32> {
    let centroid = centroid(vectors.data, vectors.dims);
    let mut best = (f32::INFINITY, 0_u32);
    for at in 0..n {
        let d = finite(metric.distance(&centroid, vectors.row(at)?), "metric")?;
        let id = u32::try_from(at).map_err(|_| corrupt("a build has too many points"))?;
        if d < best.0 {
            best = (d, id);
        }
    }
    Ok(best.1)
}

/// The mean of flat vectors of `dims` coordinates.
pub(super) fn centroid(data: &[f32], dims: usize) -> Vec<f32> {
    let mut sum = vec![0.0_f32; dims];
    let mut count = 0.0_f32;
    for v in data.chunks_exact(dims.max(1)) {
        sum.iter_mut().zip(v).for_each(|(s, x)| *s += x);
        count += 1.0_f32;
    }
    if count > 0.0_f32 {
        for s in &mut sum {
            *s /= count;
        }
    }
    sum
}

/// The row of node `id` in a build's own vectors.
pub(super) fn row(id: u32) -> usize {
    usize::try_from(id).unwrap_or(usize::MAX)
}
