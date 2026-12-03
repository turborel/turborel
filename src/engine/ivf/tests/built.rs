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

/// An index of the vectors of `flat`, `dims` each, inserted one by one in
/// the order of `order`, each of its own row, and row 0's pair once more.
fn inserted(flat: &[f32], dims: usize, quantizer: Option<Arc<dyn Quantizer>>, order: &[usize]) -> Ivf {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let ivf = Ivf::create(pool, file, &config(dims), (euclidean(), quantizer), &budget).unwrap();
    for &i in order.iter().chain([0].iter()) {
        ivf.insert(flat.chunks_exact(dims).nth(i).unwrap(), row(i)).unwrap();
    }
    ivf
}

/// Verifies: [DESIGN] RULES.md D1565, D1580, D1569. An index of enough
/// entries, row 0's pair inserted twice, trained as its build ends holds
/// the same index whatever order its entries came in and on any number of
/// threads: inserted in row order and trained on one thread, or inserted
/// last first and trained on four, its centroids are the same bit for
/// bit, each list holds the same rows in the same order, each counted
/// alike, and its fingerprint is one, coded or not. It is the index a
/// whole load of the entries in row order makes. Trained, it trains no
/// more as a build ends.
#[test]
fn a_build_trains_one_index_whatever_order_its_entries_came_in() {
    let dims = 8;
    let n = 2_000;
    let flat = clustered(n, dims, 20, 53);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    let forward: Vec<usize> = (0..n).collect();
    let backward: Vec<usize> = (0..n).rev().collect();
    for quantizer in [None, Some(sq8)] {
        let alone = inserted(&flat, dims, quantizer.clone(), &forward);
        let spread = inserted(&flat, dims, quantizer.clone(), &backward);
        assert!(alone.train_built(&Alone).unwrap(), "trained in its build");
        assert!(spread.train_built(&Workers::default()).unwrap(), "trained in its build");
        assert!(spread.shape().unwrap().0 > 1);
        assert_eq!(centroids(&spread), centroids(&alone));
        assert_eq!(spread.held().unwrap(), alone.held().unwrap());
        assert_eq!(spread.counts().unwrap(), alone.counts().unwrap());
        assert_eq!(spread.fingerprint().unwrap(), alone.fingerprint().unwrap());
        let budget = MemoryBudget::new(usize::MAX);
        let (pool, file) = pages(&budget);
        let whole = Ivf::create(pool, file, &config(dims), (euclidean(), quantizer.clone()), &budget).unwrap();
        let mut entries = [0].iter().chain(forward.iter()).map(|&i| Ok((flat[i * dims..(i + 1) * dims].to_vec(), row(i))));
        whole.load(&mut entries, &Alone).unwrap();
        assert_eq!(whole.fingerprint().unwrap(), alone.fingerprint().unwrap(), "a whole load in row order");
        assert_eq!(whole.held().unwrap(), alone.held().unwrap());
        assert!(!spread.train_built(&Workers::default()).unwrap(), "trained already");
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
    state.extend_from_slice(&0_u32.to_le_bytes());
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
