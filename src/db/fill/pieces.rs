//! \[DESIGN\] The workers of a fill, running the pieces of the jobs a
//! method's adds made ready are cut into (RULES.md D1568). A method whose
//! adds are split in two (`Index::prepared_load`) may write a batch of its
//! entries made ready as pieces at once (`PreparedLoad::add_all`). Each
//! `each` it asks is a run of morsels of the fill's degree
//! (`fill/spread.rs`), each piece run through the fill's own reference to
//! the index, so a method that holds no reference to itself hands its
//! pieces to other threads. The parts read meanwhile wait at their window
//! while a batch is written, so the threads of both stay about the degree.

use std::sync::Arc;

use super::spread::Workers;
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::index::{Index, Job, LoadKind, Pieces};

/// The fill's workers, running the pieces of `index`'s adds of `kind`.
pub(super) struct FillPieces<'a> {
    pub(super) workers: Workers<'a>,
    pub(super) index: Arc<dyn Index>,
    pub(super) kind: LoadKind,
}

/// The error of a method that gave no split add to run pieces of.
fn not_prepared() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an index whose pieces a fill runs gives no split add")
}

impl Pieces for FillPieces<'_> {
    fn degree(&self) -> usize {
        self.workers.degree()
    }

    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        let (index, kind) = (Arc::clone(&self.index), self.kind);
        self.workers.each(count, Arc::new(move |n| index.prepared_load(kind).ok_or_else(not_prepared)?.piece(&*job, n)))
    }
}
