//! \[DESIGN\] The workers of a fill, running the pieces of the jobs a
//! method's load is cut into (RULES.md D1568). A method whose adds are
//! split in two (`Index::prepared_load`) may write a batch of its entries
//! made ready as pieces at once (`PreparedLoad::add_all`). One whose load
//! is cut at its sort may load ranges of its keys at once
//! (`SortedLoad::load_ranges`). Each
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

/// The fill's workers, running the pieces of `index`'s load of `kind` by
/// `via`.
pub(super) struct FillPieces<'a> {
    pub(super) workers: Workers<'a>,
    pub(super) index: Arc<dyn Index>,
    pub(super) kind: LoadKind,
    pub(super) via: Via,
}

/// The load whose pieces a fill runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Via {
    /// Its adds split in two (`Index::prepared_load`).
    Prepared,
    /// Its load cut at its sort (`Index::sorted_load`).
    Sorted,
}

/// The error of a method that gave no load to run pieces of.
fn not_given() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an index whose pieces a fill runs gives no load of them")
}

/// Runs piece `n` of `job` of `index`'s load of `kind` by `via`.
///
/// # Errors
///
/// The piece's, and SQLCODE -910 if the index gives no such load.
fn run(index: &dyn Index, (kind, via): (LoadKind, Via), job: &Job, n: usize) -> Result<()> {
    match via {
        Via::Prepared => index.prepared_load(kind).ok_or_else(not_given)?.piece(job, n),
        Via::Sorted => index.sorted_load(kind).ok_or_else(not_given)?.piece(job, n),
    }
}

impl Pieces for FillPieces<'_> {
    fn degree(&self) -> usize {
        self.workers.degree()
    }

    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        let (index, load) = (Arc::clone(&self.index), (self.kind, self.via));
        self.workers.each(count, Arc::new(move |n| run(&*index, load, &*job, n)))
    }
}
