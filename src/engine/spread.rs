//! \[DESIGN\] Work a structure's load spreads over threads (RULES.md D1569).
//! A load whose passes run over every vector, as k-means assigns each to its
//! nearest centroid and Vamana links each node to its nearest, cuts a pass
//! into numbered pieces and hands them to a `Spread`, which runs them on the
//! threads it has. A parallel fill gives one of its workers
//! (`db/fill/spread.rs`), and `Alone` runs every piece on the calling thread.
//!
//! A load cuts its pieces by its data alone, never by the threads, and
//! gathers their results in the order of their numbers. So what it builds
//! is the same at any degree, its sums of floats added in one order.

use std::sync::{Arc, Mutex};

use crate::error::Result;
use crate::sync::lock;

/// The work of each piece, by its number.
pub type Piece = Arc<dyn Fn(usize) -> Result<()> + Send + Sync>;

/// \[DESIGN\] (RULES.md D1569) Threads that run a load's pieces.
///
/// Contract (RULES.md R-SAFE-3). `each` runs `work` of every number below
/// `count`, each once, on up to `degree` threads at once, and returns once
/// none runs. Past a piece that fails it may leave the pieces after it
/// unrun, and it gives the error of the first, in number order, to fail.
pub trait Spread {
    /// The threads it runs pieces on at most, 1 or more.
    fn degree(&self) -> usize;

    /// Runs `work` of each number below `count`.
    ///
    /// # Errors
    ///
    /// The first piece's to fail, and SQLCODE -920 if the statement that
    /// asked is canceled.
    fn each(&self, count: usize, work: Piece) -> Result<()>;
}

/// \[DESIGN\] Every piece run in turn on the calling thread.
pub struct Alone;

impl Spread for Alone {
    fn degree(&self) -> usize {
        1
    }

    fn each(&self, count: usize, work: Piece) -> Result<()> {
        (0..count).try_for_each(|n| work(n))
    }
}

/// The results of `work` of each number below `count`, run by `spread`,
/// in the order of their numbers.
///
/// # Errors
///
/// As `Spread::each`, and SQLCODE -910 if a result's slot is poisoned or
/// a piece gave none.
pub fn gather<T, F>(spread: &dyn Spread, count: usize, work: F) -> Result<Vec<T>>
where
    T: Send + 'static,
    F: Fn(usize) -> Result<T> + Send + Sync + 'static,
{
    let slots: Arc<Mutex<Vec<Option<T>>>> = Arc::new(Mutex::new((0..count).map(|_| None).collect()));
    let piece: Piece = {
        let slots = Arc::clone(&slots);
        Arc::new(move |n| {
            let made = work(n)?;
            // Scoped to the one store (R-ERR-4).
            if let Some(slot) = lock(&slots)?.get_mut(n) {
                *slot = Some(made);
            }
            Ok(())
        })
    };
    spread.each(count, piece)?;
    let taken = std::mem::take(&mut *lock(&slots)?);
    taken.into_iter().map(|made| made.ok_or_else(unmade)).collect()
}

/// \[DESIGN\] (RULES.md D1569) The distances a piece of a pass measures, about.
/// A piece is to be long beside what taking it costs, a morsel's atomic
/// step and the landing of its result, a few microseconds, and short
/// enough that a pass cuts into many. A distance of 16 dimensions costs
/// about 12 ns, as a whole load of 200,000 vectors in 447 lists measures
/// about 580 million in 6.6 s. So 16,384 of them take about 0.2 ms, a hundred
/// times the cost of taking the piece. A seeding round of 100,000 points,
/// one distance each, is then 7 pieces, and a Lloyd's step of 447 centres
/// is 2,700, so every worker has pieces to the end of each pass. Wider
/// vectors make each piece longer, never shorter. The pieces are cut by
/// the points and centres alone, never by the threads. A sweep of 4,096,
/// 16,384 and 65,536 over a whole load of 200,000 vectors of 16
/// dimensions on four threads found its time within 1 percent at each, so
/// the middle one is kept.
pub const PIECE_DISTANCES: usize = 1 << 14;

/// `each` of every point of `points`, `dims` each, in point order, each
/// point measuring about `measures` distances. The points are cut into
/// pieces of about `PIECE_DISTANCES` distances, run by `spread`.
///
/// # Errors
///
/// As `Spread::each`.
pub fn per_point<T, F>(spread: &dyn Spread, (points, dims): (&Arc<Vec<f32>>, usize), measures: usize, each: F) -> Result<Vec<T>>
where
    T: Send + 'static,
    F: Fn(&[f32]) -> T + Send + Sync + 'static,
{
    let dims = dims.max(1);
    let n = points.len().checked_div(dims).unwrap_or(0);
    let step = PIECE_DISTANCES.checked_div(measures.max(1)).unwrap_or(1).max(1);
    let points = Arc::clone(points);
    let made = gather(spread, n.div_ceil(step), move |piece| {
        let from = piece.saturating_mul(step).saturating_mul(dims);
        let to = piece.saturating_add(1).saturating_mul(step).saturating_mul(dims).min(points.len());
        Ok(points.get(from..to).unwrap_or_default().chunks_exact(dims).map(&each).collect::<Vec<T>>())
    })?;
    Ok(made.into_iter().flatten().collect())
}

/// The error of a piece that gave no result.
fn unmade() -> crate::error::SqlError {
    crate::error::SqlError::new(crate::error::Code::Api, "[DESIGN] a piece of a spread load gave no result")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Code, SqlError};

    /// Verifies: [DESIGN] RULES.md D1569. Pieces run alone are gathered in
    /// the order of their numbers.
    #[test]
    fn alone_gathers_every_piece_in_number_order() {
        let got = gather(&Alone, 5, |n| Ok(n * 10)).expect("gathered");
        assert_eq!(got, vec![0, 10, 20, 30, 40]);
    }

    /// Verifies: [DESIGN] RULES.md D1569. No piece gathers nothing, on the
    /// one thread.
    #[test]
    fn alone_of_no_piece_gathers_nothing() {
        let got: Vec<usize> = gather(&Alone, 0, Ok).expect("gathered");
        assert_eq!(got, Vec::<usize>::new());
        assert_eq!(Alone.degree(), 1);
    }

    /// Verifies: [DESIGN] RULES.md D1569. The first piece to fail is the
    /// error, and no piece past it runs alone.
    #[test]
    fn the_first_piece_to_fail_is_the_error_and_none_past_it_runs() {
        let ran = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ran);
        let got = gather(&Alone, 6, move |n| {
            seen.lock().expect("ran").push(n);
            if n >= 2 { Err(SqlError::new(Code::Api, format!("[DESIGN] {n}"))) } else { Ok(n) }
        });
        assert_eq!(got.expect_err("failed").msg, "2");
        assert_eq!(*ran.lock().expect("ran"), vec![0, 1, 2]);
    }

    /// A spread that runs no piece, as one that broke would.
    struct Idle;

    impl Spread for Idle {
        fn degree(&self) -> usize {
            1
        }
        fn each(&self, _count: usize, _work: Piece) -> Result<()> {
            Ok(())
        }
    }

    /// Verifies: [DESIGN] RULES.md D1569. A piece that gave no result is
    /// SQLCODE -910, never a result missing.
    #[test]
    fn a_piece_that_gave_no_result_is_an_internal_error() {
        let got = gather(&Idle, 2, Ok);
        assert_eq!(got.expect_err("unmade").sqlcode(), -910_i32);
    }
}
