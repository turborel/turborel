//! Tests of an HNSW graph that keeps codes trained as a build beside
//! writers ends (RULES.md D1565, D1584). A spread that runs the pieces
//! last first stands for the fill's workers.

use std::sync::Mutex;

use super::*;
use crate::engine::spread::{Piece, Spread};
use crate::sync::lock;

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

/// Verifies: [DESIGN] RULES.md D1565, D1584, D1569. A graph of enough
/// nodes, one removed, trained as its build ends on four threads, its
/// codes made in pieces, holds what maintenance trains of the same graph
/// on one: one fingerprint, which covers its codebook and codes. Trained,
/// it trains no more as a build ends.
#[test]
fn a_build_trains_what_maintenance_trains() {
    let dims = 8;
    let flat = clustered(1_200, dims, 12, 67);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let (maintained, _) = built(&flat, dims, Some(Arc::clone(&sq8)));
    let (trained, _) = built(&flat, dims, Some(sq8));
    for hnsw in [&maintained, &trained] {
        hnsw.remove(&flat[..dims], row(0)).unwrap();
    }
    let untrained = trained.fingerprint().unwrap();
    assert!(maintained.maintain().unwrap());
    assert!(trained.train_built(&Workers::default()).unwrap(), "trained in its build");
    assert_ne!(trained.fingerprint().unwrap(), untrained);
    assert_eq!(trained.fingerprint().unwrap(), maintained.fingerprint().unwrap());
    assert!(!trained.train_built(&Workers::default()).unwrap(), "trained already");
    assert!(!trained.maintenance_due(), "nothing left to train");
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
