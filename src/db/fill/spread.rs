//! \[DESIGN\] The workers of a fill, as the threads a load's passes run on
//! (RULES.md D1569). A load that takes every entry before it writes any
//! (`Index::spread_load`) is handed them in order by the fill of D1527, and
//! with them a `Spread` of the fill's degree. Each `each` it asks is a run
//! of morsels (`exec/parallel/run.rs`), its pieces taken as morsels are, on
//! the thread filling the index and the database's workers, no more than
//! the fill's degree at once, each looking first at the fill's cancel. The
//! parts are all read by the time a load has taken its last entry, so its
//! pieces have the workers to themselves.

use std::sync::Arc;

use super::State;
use crate::engine::spread::{Piece, Spread};
use crate::error::Result;
use crate::exec::{Morsels, Work};
use crate::txn::Stop;

/// The workers of a fill of `degree` threads, stopped by `stop`, if given.
pub(super) struct Workers<'a> {
    pub(super) st: &'a State,
    pub(super) stop: Option<Arc<Stop>>,
    pub(super) degree: usize,
}

impl Spread for Workers<'_> {
    fn degree(&self) -> usize {
        self.degree.max(1)
    }

    fn each(&self, count: usize, work: Piece) -> Result<()> {
        let work: Work<()> = Box::new(move |n| work(n));
        // A run gives its results in number order, the first to fail last.
        Morsels::stopped(self.st, self.stop.clone(), (count, self.degree()), work, None).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::db::Database;
    use crate::engine::spread::gather;
    use crate::error::{Code, SqlError};

    /// Verifies: [DESIGN] RULES.md D1569. A fill's workers run every piece
    /// once, on as many threads as its degree, and gather them in number
    /// order.
    #[test]
    fn a_fills_workers_run_each_piece_once_in_number_order() {
        let db = Database::new();
        let st = db.snapshot().unwrap();
        let workers = Workers { st: &st, stop: None, degree: 4 };
        assert_eq!(workers.degree(), 4);
        let ran = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&ran);
        let got = gather(&workers, 100, move |n| {
            seen.fetch_add(1, Ordering::Relaxed);
            Ok(n.saturating_mul(3))
        })
        .unwrap();
        assert_eq!(got, (0..100).map(|n| n * 3).collect::<Vec<_>>());
        assert_eq!(ran.load(Ordering::Relaxed), 100);
    }

    /// Verifies: [DESIGN] RULES.md D1569. Of pieces that fail, the error is
    /// the first's in number order, and a degree of 0 runs on one thread.
    #[test]
    fn the_first_piece_to_fail_on_a_fills_workers_is_the_error() {
        let db = Database::new();
        let st = db.snapshot().unwrap();
        let workers = Workers { st: &st, stop: None, degree: 0 };
        assert_eq!(workers.degree(), 1);
        let failed = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&failed);
        let got = gather(&workers, 20, move |n| {
            if n % 5 == 3 {
                noted.lock().unwrap().push(n);
                return Err(SqlError::new(Code::Api, format!("[DESIGN] piece {n}")));
            }
            Ok(n)
        });
        assert_eq!(got.unwrap_err().msg, "piece 3");
        assert_eq!(failed.lock().unwrap().first(), Some(&3));
    }

    /// Verifies: [DESIGN] RULES.md D1569, D1523. A fill's workers whose
    /// fill is canceled run no piece and raise SQLCODE -920.
    #[test]
    fn a_canceled_fills_workers_raise_its_cancel() {
        let db = Database::new();
        let st = db.snapshot().unwrap();
        let stop = Arc::new(Stop::default());
        let _window = stop.window();
        stop.cancel();
        let workers = Workers { st: &st, stop: Some(Arc::clone(&stop)), degree: 4 };
        let got = gather(&workers, 8, Ok);
        assert_eq!(got.unwrap_err().sqlcode(), -920_i32);
    }
}
