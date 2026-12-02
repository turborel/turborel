//! Tests of a DiskANN index that keeps codes trained as a build beside
//! writers ends (RULES.md D1565, D1584). A spread that runs the pieces
//! last first stands for the fill's workers.

use super::*;
use crate::engine::spread::{Piece, Spread};

/// A spread of four threads that runs each pass's pieces last first.
struct Backwards;

impl Spread for Backwards {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, count: usize, work: Piece) -> Result<()> {
        (0..count).rev().try_for_each(|n| work(n))
    }
}

/// An index of `points` inserted with rows 0.., its maintenance not done.
fn inserted(points: &[Vec<f32>]) -> DiskAnn {
    let (pool, file, budget) = pool();
    let index = DiskAnn::create(pool, file, layout(16, 24), (tuning(), plugins(true)), budget).unwrap();
    for (row, p) in (0_u64..).zip(points) {
        index.insert(p, row).unwrap();
    }
    index
}

/// Verifies: [DESIGN] RULES.md D1565, D1584, D1569. An index of
/// `Tuning::train_at` nodes and more, trained as its build ends on four
/// threads, its codebook's passes and codes in pieces, holds what
/// maintenance trains of the same nodes on one: one fingerprint, which
/// covers its codebook. Trained, or one node short, it trains nothing.
#[test]
fn a_build_trains_what_maintenance_trains() {
    let (points, _) = dataset(600, 0, (16, 8), 73);
    let (maintained, trained) = (inserted(&points), inserted(&points));
    let untrained = trained.fingerprint().unwrap();
    assert!(maintained.maintain().unwrap());
    assert!(trained.train_due(&Backwards).unwrap(), "trained in its build");
    assert!(read(&trained.inner.book).unwrap().codes.is_some());
    assert_ne!(trained.fingerprint().unwrap(), untrained);
    assert_eq!(trained.fingerprint().unwrap(), maintained.fingerprint().unwrap());
    assert!(!trained.train_due(&Backwards).unwrap(), "trained already");
    let short = inserted(&points[..511]);
    assert!(!short.train_due(&Backwards).unwrap(), "one short");
    assert!(read(&short.inner.book).unwrap().codes.is_none());
}
