//! Tests of an IVF index trained as a build beside writers ends (RULES.md
//! D1565, D1580). A spread that runs the pieces last first stands for the
//! fill's workers.

use std::sync::Mutex;

use super::*;
use crate::engine::spread::{Piece, Spread};
use crate::sync::{lock, read};

/// A spread of four threads that runs each pass's pieces last first. Given
/// an index and a vector, it inserts that vector into the index once, as
/// its first pass begins, as a writer beside the training would.
#[derive(Default)]
struct Workers {
    writer: Mutex<Option<(Ivf, Vec<f32>)>>,
}

impl Spread for Workers {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, count: usize, work: Piece) -> Result<()> {
        if let Some((ivf, v)) = lock(&self.writer)?.take() {
            ivf.insert(&v, 1_000_000)?;
        }
        (0..count).rev().try_for_each(|n| work(n))
    }
}

/// The bits of `ivf`'s centroids.
fn centroids(ivf: &Ivf) -> Vec<u32> {
    read(&ivf.inner.state).unwrap().shape.centroids.iter().map(|x| x.to_bits()).collect()
}

/// Verifies: [DESIGN] RULES.md D1565, D1580, D1569. An index of enough
/// entries, one pair inserted twice, trained as its build ends on four
/// threads holds what maintenance trains of the same entries on one: its
/// centroids bit for bit, the same rows in each list in their order, each
/// counted alike, and one fingerprint, coded or not. Trained, it trains
/// no more as a build ends.
#[test]
fn a_build_trains_what_maintenance_trains() {
    let dims = 8;
    let flat = clustered(2_000, dims, 20, 53);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    for quantizer in [None, Some(sq8)] {
        let (maintained, _) = built(&flat, dims, quantizer.clone());
        let (trained, _) = built(&flat, dims, quantizer.clone());
        for ivf in [&maintained, &trained] {
            ivf.insert(&flat[..dims], row(0)).unwrap();
        }
        assert!(maintained.maintain().unwrap());
        assert!(trained.train_built(&Workers::default()).unwrap(), "trained in its build");
        assert!(trained.shape().unwrap().0 > 1);
        assert_eq!(centroids(&trained), centroids(&maintained));
        assert_eq!(trained.held().unwrap(), maintained.held().unwrap());
        assert_eq!(trained.counts().unwrap(), maintained.counts().unwrap());
        assert_eq!(trained.fingerprint().unwrap(), maintained.fingerprint().unwrap());
        assert!(!trained.train_built(&Workers::default()).unwrap(), "trained already");
    }
}

/// Verifies: [DESIGN] RULES.md D1565, D1580 (MC/DC of what lets a build
/// train). Each case differs from a build that trains by one condition,
/// and trains nothing: one entry short of `MIN_LISTS` lists of
/// `TRAIN_PER_LIST`, a database following a log, a codec held untrained,
/// and a write beside the training, whose work is let go and left to
/// maintenance. Each stays one list with all its entries.
#[test]
fn a_build_trains_only_an_untrained_index_of_enough_entries() {
    let dims = 8;
    let enough = MIN_LISTS * TRAIN_PER_LIST;
    let flat = clustered(enough, dims, 16, 59);
    let one_list = |ivf: &Ivf, live: u64| {
        assert_eq!(ivf.shape().unwrap().0, 1);
        assert_eq!(ivf.counts().unwrap().0, live);
    };
    let (short, _) = built(&flat[..(enough - 1) * dims], dims, None);
    assert!(!short.train_built(&Workers::default()).unwrap(), "one short");
    one_list(&short, u64::try_from(enough - 1).unwrap());
    let (followed, _) = built(&flat, dims, None);
    followed.follow(true);
    assert!(!followed.train_built(&Workers::default()).unwrap(), "following");
    one_list(&followed, u64::try_from(enough).unwrap());
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let (coded, _) = built(&[], dims, Some(Arc::clone(&sq8)));
    let mut state = 0_u32.to_le_bytes().to_vec();
    state.push(1);
    let mut book = Vec::new();
    sq8.train(&flat, dims, 7).unwrap().write(&mut book);
    state.extend_from_slice(&u32::try_from(book.len()).unwrap().to_le_bytes());
    state.extend_from_slice(&book);
    coded.train_as(&state).unwrap();
    for (i, v) in flat.chunks_exact(dims).enumerate() {
        coded.insert(v, row(i)).unwrap();
    }
    assert!(!coded.train_built(&Workers::default()).unwrap(), "a codec held");
    one_list(&coded, u64::try_from(enough).unwrap());
    let (written, _) = built(&flat, dims, None);
    let beside = Workers { writer: Mutex::new(Some((written.clone(), flat[..dims].to_vec()))) };
    assert!(!written.train_built(&beside).unwrap(), "written beside");
    one_list(&written, u64::try_from(enough + 1).unwrap());
    assert!(written.maintenance_due() && written.maintain().unwrap(), "left to maintenance");
}

/// Verifies: [DESIGN] RULES.md D1565, D1523. A build whose training's
/// pieces fail, as a fill canceled, raises their error and leaves the
/// index as it was, untrained and holding every entry.
#[test]
fn a_canceled_training_leaves_the_index_as_it_was() {
    struct Canceled;
    impl Spread for Canceled {
        fn degree(&self) -> usize {
            4
        }
        fn each(&self, _count: usize, _work: Piece) -> Result<()> {
            Err(SqlError::new(Code::Cancelled, "[DESIGN] canceled"))
        }
    }
    let dims = 8;
    let flat = clustered(1_000, dims, 10, 61);
    let (ivf, _) = built(&flat, dims, None);
    assert_eq!(ivf.train_built(&Canceled).unwrap_err().code, Code::Cancelled);
    assert_eq!(ivf.shape().unwrap().0, 1);
    assert_eq!(ivf.counts().unwrap().0, 1_000);
}
