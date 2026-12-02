//! Tests of a DiskANN index that keeps codes trained as a build beside
//! writers ends (RULES.md D1565, D1584). A spread that runs the pieces
//! last first stands for the fill's workers.

use super::*;
use crate::engine::spread::{Alone, Piece, Spread};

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

/// An index of `points` inserted with rows 0.., last first if
/// `backward`, its maintenance not done.
fn inserted(points: &[Vec<f32>], backward: bool) -> DiskAnn {
    let (pool, file, budget) = pool();
    let index = DiskAnn::create(pool, file, layout(16, 24), (tuning(), plugins(true)), budget).unwrap();
    let mut rows: Vec<(u64, &Vec<f32>)> = (0_u64..).zip(points).collect();
    if backward {
        rows.reverse();
    }
    for (row, p) in rows {
        index.insert(p, row).unwrap();
    }
    index
}

/// The bytes of `index`'s codebook, if it keeps codes.
fn book(index: &DiskAnn) -> Option<Vec<u8>> {
    read(&index.inner.book).unwrap().codes.as_ref().map(|codes| codes.write())
}

/// Verifies: [DESIGN] RULES.md D1565, D1584, D1569. An index of
/// `Tuning::train_at` nodes and more, trained as its build ends, trains
/// one codebook whatever order its nodes came in and on any number of
/// threads: inserted in row order and trained on one thread, or last first
/// and trained on four, its codebook's passes and codes in pieces. Of
/// nodes inserted in row order it trains what maintenance trains, by one
/// fingerprint, which covers its codebook. Trained, or one node short, it
/// trains nothing.
#[test]
fn a_build_trains_one_codebook_whatever_order_its_nodes_came_in() {
    let (points, _) = dataset(600, 0, (16, 8), 73);
    let (maintained, trained, backward) = (inserted(&points, false), inserted(&points, false), inserted(&points, true));
    let untrained = trained.fingerprint().unwrap();
    assert!(maintained.maintain().unwrap());
    assert!(trained.train_built(&Alone).unwrap(), "trained in its build");
    assert!(backward.train_built(&Backwards).unwrap(), "trained in its build");
    assert!(book(&trained).is_some());
    assert_eq!(book(&backward), book(&trained));
    assert_ne!(trained.fingerprint().unwrap(), untrained);
    assert_eq!(trained.fingerprint().unwrap(), maintained.fingerprint().unwrap());
    assert!(!trained.train_built(&Backwards).unwrap(), "trained already");
    let short = inserted(&points[..511], false);
    assert!(!short.train_built(&Backwards).unwrap(), "one short");
    assert!(book(&short).is_none());
}
