//! Tests of an IVF whole load whose distances are measured in pieces on
//! other threads (RULES.md D1569). A spread that runs the pieces in
//! another order than one thread does stands for a fill's workers.

use std::sync::Mutex;

use super::*;
use crate::engine::spread::{Piece, Spread};
use crate::error::SqlError;
use crate::sync::{lock, read};

/// A spread of four threads that runs each pass's pieces last first, and
/// counts the pieces it ran.
#[derive(Default)]
struct Backwards {
    ran: Mutex<usize>,
}

impl Spread for Backwards {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, count: usize, work: Piece) -> Result<()> {
        {
            let mut ran = lock(&self.ran)?;
            *ran = ran.saturating_add(count);
        }
        (0..count).rev().try_for_each(|n| work(n))
    }
}

/// A spread whose every pass fails, as a fill canceled does.
struct Canceled;

impl Spread for Canceled {
    fn degree(&self) -> usize {
        4
    }
    fn each(&self, _count: usize, _work: Piece) -> Result<()> {
        Err(SqlError::new(Code::Cancelled, "[DESIGN] canceled"))
    }
}

/// The bits of each float of `v`, which compare as the floats' own.
fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// Verifies: [DESIGN] RULES.md D1569. k-means trained with its distances
/// measured in pieces, run in another order on other threads, gives the
/// centres bit for bit that it gives on one thread, and its passes are cut
/// into many pieces.
#[test]
fn kmeans_gives_the_same_centres_at_any_degree() {
    let (dims, k) = (8, 40);
    let flat = Arc::new(clustered(6_000, dims, 30, 17));
    let metric = euclidean();
    let alone = kmeans::train(&metric, &flat, (dims, k), 5, &Alone).unwrap();
    let backwards = Backwards::default();
    let spread = kmeans::train(&metric, &flat, (dims, k), 5, &backwards).unwrap();
    assert_eq!(alone.len(), dims * k);
    assert_eq!(bits(&alone), bits(&spread));
    let ran = *backwards.ran.lock().unwrap();
    assert!(ran > 2 * k, "{ran} pieces");
}

/// Verifies: [DESIGN] RULES.md D1569. A pass over points is cut into
/// pieces of about `PIECE_DISTANCES` distances each, by the points and the
/// distances a point measures alone, and its results come back in point
/// order whatever order the pieces run in. No point gives no piece.
#[test]
fn a_pass_is_cut_by_its_points_and_gathered_in_point_order() {
    // Pieces of 4,096 points, as a point measures 4 distances, and one
    // point past three of them.
    const POINTS: usize = 3 * 4_096 + 1;
    assert_eq!(crate::engine::spread::PIECE_DISTANCES, 16_384);
    let (dims, n) = (2, POINTS);
    let flat: Arc<Vec<f32>> = Arc::new((0..n).flat_map(|i| [f32::from(u16::try_from(i % 60_000).unwrap()), 1.0]).collect());
    let backwards = Backwards::default();
    let got = crate::engine::spread::per_point(&backwards, (&flat, dims), 4, |v| v[0]).unwrap();
    assert_eq!(got, flat.chunks_exact(dims).map(|v| v[0]).collect::<Vec<_>>());
    assert_eq!(*backwards.ran.lock().unwrap(), 4, "3 pieces and one of a single point");
    let none = Backwards::default();
    assert_eq!(crate::engine::spread::per_point(&none, (&Arc::new(Vec::new()), dims), 4, |v| v[0]).unwrap(), Vec::<f32>::new());
    assert_eq!(*none.ran.lock().unwrap(), 0);
}

/// The index a whole load of `flat` builds, its distances measured by
/// `spread`, coded by `quantizer` if given.
fn loaded(flat: &[f32], dims: usize, quantizer: Option<Arc<dyn Quantizer>>, spread: &dyn Spread) -> Result<Ivf> {
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let ivf = Ivf::create(pool, file, &config(dims), (euclidean(), quantizer), &budget)?;
    let mut entries = flat.chunks_exact(dims).enumerate().map(|(i, v)| Ok((v.to_vec(), row(i))));
    ivf.load(&mut entries, spread)?;
    Ok(ivf)
}

/// Verifies: [DESIGN] RULES.md D1569, vector_standard §10.4. A whole load
/// whose k-means and choice of lists are measured in pieces on other
/// threads builds the index one thread builds, its centroids bit for bit
/// and each list's entries in their order, coded or not.
#[test]
fn a_spread_load_builds_the_index_one_thread_builds() {
    let dims = 16;
    let flat = clustered(4_000, dims, 25, 41);
    let sq8: Arc<dyn Quantizer> = Arc::new(Sq8);
    for quantizer in [None, Some(sq8)] {
        let alone = loaded(&flat, dims, quantizer.clone(), &Alone).unwrap();
        let spread = loaded(&flat, dims, quantizer.clone(), &Backwards::default()).unwrap();
        let centroids = |ivf: &Ivf| bits(&read(&ivf.inner.state).unwrap().shape.centroids);
        assert!(alone.shape().unwrap().0 > 1, "trained");
        assert_eq!(centroids(&alone), centroids(&spread));
        assert_eq!(alone.shape().unwrap(), spread.shape().unwrap());
        assert_eq!(alone.held().unwrap(), spread.held().unwrap());
        assert!(alone.held().unwrap().1.is_empty(), "{:?}", alone.held().unwrap().1);
    }
}

/// Verifies: [DESIGN] RULES.md D1569, D1523. A whole load whose pieces
/// fail raises their error and leaves the index empty, as a fill canceled
/// leaves it.
#[test]
fn a_load_whose_pieces_fail_raises_their_error_and_holds_nothing() {
    let dims = 8;
    let flat = clustered(2_000, dims, 10, 43);
    let error = loaded(&flat, dims, None, &Canceled).err().unwrap();
    assert_eq!(error.code, Code::Cancelled);
    let empty = loaded(&[], dims, None, &Canceled).unwrap();
    assert_eq!(empty.counts().unwrap(), (0, 0));
}

/// Verifies: [DESIGN] RULES.md D1565. A run of inserts adds what inserting
/// each in turn adds, the same entries in the same lists, and a pair given
/// twice is counted twice. A vector of the wrong length refuses the run
/// before any of it is written.
#[test]
fn a_run_of_inserts_adds_what_each_insert_adds() {
    let dims = 8;
    let flat = clustered(1_500, dims, 10, 47);
    let (each, _budget) = built(&flat, dims, None);
    each.insert(&flat[..dims], row(0)).unwrap();
    let budget = MemoryBudget::new(usize::MAX);
    let (pool, file) = pages(&budget);
    let run = Ivf::create(pool, file, &config(dims), (euclidean(), None), &budget).unwrap();
    let mut vectors: Vec<(Vec<f32>, u64)> = flat.chunks_exact(dims).enumerate().map(|(i, v)| (v.to_vec(), row(i))).collect();
    vectors.push((flat[..dims].to_vec(), row(0)));
    for part in vectors.chunks(700) {
        run.insert_run(part).unwrap();
    }
    assert_eq!(run.held().unwrap(), each.held().unwrap());
    assert_eq!(run.counts().unwrap(), each.counts().unwrap());
    run.remove(&flat[..dims], row(0)).unwrap();
    assert_eq!(run.rows(&flat[..dims]).unwrap(), vec![row(0)], "counted twice");
    let wrong = [(vec![1.0_f32; dims], row(9_000)), (vec![1.0_f32; 3], row(9_001))];
    assert_eq!(run.insert_run(&wrong).unwrap_err().code, Code::Api, "a vector of 3 dimensions refused");
    assert_eq!(run.rows(&wrong[0].0).unwrap(), Vec::<u64>::new(), "nothing of a refused run");
}
