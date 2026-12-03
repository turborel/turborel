//! Unit tests of a Vamana pass in batches. They cover the batches' sizes, the back
//! edges grouped by node, a back edge added and pruned under its node's
//! lock, a pass writing each point's chosen edges, and a graph the same
//! whatever order the pieces run in.

use super::super::tests::{clustered, l2};
use super::super::vamana::{self, Graph};
use super::*;
use crate::engine::spread::Alone;

/// A spread that runs the pieces last first, as threads that take them in
/// another order would.
struct Backwards;

impl Spread for Backwards {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, count: usize, work: Piece) -> Result<()> {
        (0..count).rev().try_for_each(|n| work(n))
    }
}

/// The squared Euclidean metric, shared.
fn metric() -> Arc<dyn Metric> {
    Arc::new(l2)
}

/// Points of `data` (`dims` each) over a graph of `degree` and no edges.
fn points(data: Vec<f32>, dims: usize, degree: usize) -> Points {
    let n = data.len().checked_div(dims).unwrap();
    Points { data: Arc::new(data), dims, metric: metric(), graph: Arc::new(Graph::new(n, degree)), walks: Mutex::new(Vec::new()) }
}

/// The out-edges of every node of `graph`.
fn lists(graph: &Graph) -> Vec<Vec<u32>> {
    (0..u32::try_from(graph.len()).unwrap())
        .map(|id| {
            let mut out = Vec::new();
            graph.neighbours(id, &mut out).unwrap();
            out
        })
        .collect()
}

/// Verifies: [DESIGN] RULES.md D1569. A pass's batches cover its order in
/// turn, their sizes doubling from 1, each no larger than the points
/// before it plus one, and none of no points.
#[test]
fn batches_double_from_one() {
    assert_eq!(batches(0), Vec::<(usize, usize)>::new());
    assert_eq!(batches(3), vec![(0, 1), (1, 3)]);
    let all = batches(1000);
    let sizes: Vec<usize> = all.iter().map(|(lo, hi)| hi - lo).collect();
    assert_eq!(sizes, [1, 2, 4, 8, 16, 32, 64, 128, 256, 489]);
    assert!(all.windows(2).all(|w| w[0].1 == w[1].0), "each starts where the last ended");
    assert!(all.iter().all(|&(lo, hi)| hi - lo <= lo + 1), "no batch outgrows the points before it");
    assert_eq!((all.first().unwrap().0, all.last().unwrap().1), (0, 1000));
}

/// Verifies: [DESIGN] RULES.md D1569. The back edges of a batch are
/// grouped by the node they reach, each group's points in node order.
#[test]
fn back_edges_are_grouped_by_node() {
    let chosen = vec![(5, vec![1, 2]), (3, vec![2, 7]), (9, vec![2])];
    assert_eq!(back_edges_of(&chosen), vec![(1, vec![5]), (2, vec![3, 5, 9]), (7, vec![3])]);
    assert_eq!(back_edges_of(&[]), Vec::<(u32, Vec<u32>)>::new());
}

/// Verifies: [DESIGN] [DiskANN, NeurIPS 2019 Algorithm 3] RULES.md D1569.
/// A back edge is added while the list has room, an edge already there is
/// not added twice, and a list past R is pruned again by RobustPrune.
#[test]
fn back_edges_fill_a_list_then_prune_it() {
    let shared = points(vec![0.0, 1.0, 2.0, 4.0, -1.0], 1, 2);
    let bound = Bound { alpha: 1.0, degree: 2 };
    back_edges(&shared, 0, &[1], bound).unwrap();
    back_edges(&shared, 0, &[1], bound).unwrap();
    assert_eq!(lists(&shared.graph)[0], vec![1], "added once");
    back_edges(&shared, 0, &[2, 4], bound).unwrap();
    assert_eq!(lists(&shared.graph)[0], vec![1, 4], "pruned to the nearest on each side");
    back_edges(&shared, 9, &[1], bound).unwrap();
}

/// Verifies: [DESIGN] RULES.md D1569. A Vamana build gives the same graph
/// and medoid whatever order its pieces run in, so it is the same at any
/// degree, and every list is within R and holds no node itself.
#[test]
fn a_build_is_the_same_whatever_order_its_pieces_run_in() {
    let data: Vec<f32> = clustered(3000, 8, 6, 11).into_iter().flatten().collect();
    let build = Build { list: 40, alpha: 1.2, passes: 2, degree: 16, seed: 5 };
    let (one, medoid) = vamana::build((Arc::new(data.clone()), 8), build, &metric(), &Alone).unwrap();
    let (other, again) = vamana::build((Arc::new(data), 8), build, &metric(), &Backwards).unwrap();
    assert_eq!(medoid, again);
    let lists_one = lists(&one);
    assert_eq!(lists_one, lists(&other));
    for (id, list) in lists_one.iter().enumerate() {
        assert!(!list.is_empty() && list.len() <= 16, "node {id}: {list:?}");
        assert!(!list.contains(&u32::try_from(id).unwrap()), "node {id} reaches itself");
    }
}

/// Verifies: [DESIGN] RULES.md D1569. A distance that is not finite fails
/// the build's pieces, and the build raises SQLCODE -910.
#[test]
fn a_broken_metric_fails_a_batched_build() {
    let data: Vec<f32> = clustered(200, 4, 2, 3).into_iter().flatten().collect();
    let nan: Arc<dyn Metric> = Arc::new(|_: &[f32], _: &[f32]| f32::NAN);
    let build = Build { list: 10, alpha: 1.2, passes: 2, degree: 4, seed: 1 };
    let failed = vamana::build((Arc::new(data), 4), build, &nan, &Backwards).map(|_| ()).unwrap_err();
    assert_eq!(failed.sqlcode(), -910_i32);
}

/// Verifies: [DESIGN] [DiskANN, NeurIPS 2019 Algorithm 3] RULES.md D1569.
/// A pass writes each point's chosen out-edges, then adds the back edges
/// they make. Of points at 0, 1 and 2, the one at 1, searched from 0,
/// keeps both others at α = 1, and the one at 2 gains the edge back.
#[test]
fn a_pass_writes_each_points_chosen_edges_then_its_back_edges() {
    let shared = Arc::new(points(vec![0.0, 1.0, 2.0], 1, 2));
    shared.graph.set(0, &[1, 2]).unwrap();
    let build = Build { list: 10, alpha: 1.0, passes: 1, degree: 2, seed: 0 };
    pass(&shared, &[1], (0, 1.0_f64, build), &Alone).unwrap();
    assert_eq!(lists(&shared.graph), vec![vec![1, 2], vec![0, 2], vec![1]]);
}
