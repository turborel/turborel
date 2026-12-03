//! Tests of an HNSW graph that keeps codes trained as a build beside
//! writers ends (RULES.md D1565, D1584). A spread that runs the pieces
//! last first stands for the fill's workers.

use std::sync::Mutex;

use super::*;
use crate::engine::spread::Alone;
use crate::engine::spread::{Piece, Spread};
use crate::sync::{lock, read};

/// A spread of four threads that runs each pass's pieces last first. Given
/// an index and a vector, it inserts that vector into the index once, as
/// its first pass begins, as a writer beside the training would.
#[derive(Default)]
struct Workers {
    writer: Mutex<Option<(Hnsw, Vec<f32>)>>,
}

impl Spread for Workers {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, count: usize, work: Piece) -> Result<()> {
        if let Some((hnsw, v)) = lock(&self.writer)?.take() {
            hnsw.insert(&v, 1_000_000)?;
        }
        (0..count).rev().try_for_each(|n| work(n))
    }
}

/// The bytes of `hnsw`'s codebook, if it keeps codes.
fn book(hnsw: &Hnsw) -> Option<Vec<u8>> {
    let graph = read(&hnsw.inner.graph).unwrap();
    graph.codec().map(|codec| {
        let mut bytes = Vec::new();
        codec.write(&mut bytes);
        bytes
    })
}

/// An index of the vectors of `flat`, `dims` each, coded by `quantizer`,
/// inserted one by one in the order of `order`, each of its own row.
fn inserted(flat: &[f32], dims: usize, quantizer: &Arc<dyn Quantizer>, order: &[usize]) -> Hnsw {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let hnsw = Hnsw::create(pool, file, &config(dims), (euclidean(), Some(Arc::clone(quantizer))), &budget).unwrap();
    for &i in order {
        hnsw.insert(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
    }
    hnsw
}

/// Verifies: [DESIGN] RULES.md D1565, D1584, D1569. A graph of enough
/// nodes, one removed, trained as its build ends, trains one codebook
/// whatever order its nodes came in and on any number of threads: inserted
/// in row order and trained on one thread, or last first and trained on
/// four, its codes made in pieces. Each of its graphs then holds the code
/// of each node by that codebook, so a graph of either order trained on
/// four threads and on one has one fingerprint. Trained, it trains no more
/// as a build ends, and maintenance has nothing to train.
#[test]
fn a_build_trains_one_codebook_whatever_order_its_nodes_came_in() {
    let dims = 8;
    let n = 1_200;
    let flat = clustered(n, dims, 12, 67);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let forward: Vec<usize> = (0..n).collect();
    let backward: Vec<usize> = (0..n).rev().collect();
    let built = |order: &[usize], spread: &dyn Spread| {
        let hnsw = inserted(&flat, dims, &sq8, order);
        hnsw.remove(&flat[..dims], row(0)).unwrap();
        let untrained = hnsw.fingerprint().unwrap();
        assert!(hnsw.train_built(spread).unwrap(), "trained in its build");
        assert_ne!(hnsw.fingerprint().unwrap(), untrained);
        hnsw
    };
    let (alone, spread) = (built(&forward, &Alone), built(&backward, &Workers::default()));
    assert!(book(&alone).is_some());
    assert_eq!(book(&spread), book(&alone));
    assert_eq!(built(&forward, &Workers::default()).fingerprint().unwrap(), alone.fingerprint().unwrap());
    assert_eq!(built(&backward, &Alone).fingerprint().unwrap(), spread.fingerprint().unwrap());
    assert!(!spread.train_built(&Workers::default()).unwrap(), "trained already");
    let swaps = read(&spread.inner.graph).unwrap().changes();
    spread.maintain().unwrap();
    assert_eq!(read(&spread.inner.graph).unwrap().changes(), swaps, "nothing left to train");
}

/// Verifies: [DESIGN] RULES.md D1565, D1584 (MC/DC of what lets a build
/// train). Each case differs from a build that trains by one condition,
/// and trains nothing: no quantizer, one node short of HNSW.TRAIN_AT, a
/// copy following another's deltas, and a write beside the training,
/// whose work is let go and left to maintenance. Each keeps its
/// fingerprint but the last, which takes the write.
#[test]
fn a_build_trains_only_a_graph_due_its_codes() {
    let dims = 8;
    let flat = clustered(1_000, dims, 10, 71);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let untouched = |hnsw: &Hnsw, why: &str| {
        let before = hnsw.fingerprint().unwrap();
        assert!(!hnsw.train_built(&Workers::default()).unwrap(), "{why}");
        assert_eq!(hnsw.fingerprint().unwrap(), before, "{why}");
    };
    untouched(&built(&flat, dims, None).0, "no quantizer");
    untouched(&built(&flat[..999 * dims], dims, Some(Arc::clone(&sq8))).0, "one short");
    let (followed, _) = built(&flat, dims, Some(Arc::clone(&sq8)));
    followed.follow(true);
    untouched(&followed, "following");
    let (written, _) = built(&flat, dims, Some(sq8));
    let beside = Workers { writer: Mutex::new(Some((written.clone(), flat[..dims].to_vec()))) };
    assert!(!written.train_built(&beside).unwrap(), "written beside");
    assert!(written.maintenance_due() && written.maintain().unwrap(), "left to maintenance");
}
