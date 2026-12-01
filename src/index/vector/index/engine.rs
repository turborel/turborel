//! \[EXTENSION\] What a vector index method's engine does, in the terms
//! of `Index`, for `VectorIndex`. Each method (DiskANN, HNSW, IVF) adapts
//! its engine to it.

use super::super::ask::Ask;
use crate::catalog::IndexDesc;
use crate::disk::pager::PageId;
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::index::{LoadKind, Walk};

/// \[EXTENSION\] What a vector index method's engine does, in the terms
/// of `Index`, for `VectorIndex`.
pub(crate) trait Engine: Send + Sync + Sized + 'static {
    /// The method's name.
    const METHOD: &'static str;
    /// The option of its own search list or probes, which once set
    /// searches in place of its TARGET_ACCURACY (`options.rs`).
    const LIST_OPTION: &'static str;
    /// Its meta page, which reopens it.
    fn meta(&self) -> PageId;
    /// Adds one entry of `row` under `vector`.
    fn insert(&self, vector: &[f32], row: u64) -> Result<()>;
    /// \[DESIGN\] (RULES.md D1565) Adds an entry of each row of `run` under
    /// its vector, in order, beside other threads adding theirs. An engine
    /// may take its locks once for the run. By default, `insert` of each.
    ///
    /// # Errors
    ///
    /// As `insert`. The entries added before the error stay added.
    fn insert_run(&self, run: &[(Vec<f32>, u64)]) -> Result<()> {
        run.iter().try_for_each(|(vector, row)| self.insert(vector, *row))
    }
    /// Takes back one entry of `row` under `vector`, if there is one.
    fn remove(&self, vector: &[f32], row: u64) -> Result<()>;
    /// The rows with an entry under `vector`, each once.
    fn rows(&self, vector: &[f32]) -> Result<Vec<u64>>;
    /// Builds it, empty, of `entries` (`Index::load`), the pieces of its
    /// passes run by `spread` (RULES.md D1569). An engine that cuts its
    /// load into no pieces runs it on the calling thread.
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()>;
    /// \[DESIGN\] (RULES.md D1569) Whether its load of `kind` runs pieces on
    /// a fill's workers. By default not.
    fn spreads(&self, kind: LoadKind) -> bool {
        let _ = kind;
        false
    }
    /// \[DESIGN\] (RULES.md D1565) Whether its load of `kind` may be its
    /// inserts run at once, each beside others (`insert`). By default not.
    fn concurrent(&self, kind: LoadKind) -> bool {
        let _ = kind;
        false
    }
    /// Ends a load of `kind` made of inserts at once, as its own load of
    /// that kind ends.
    ///
    /// # Errors
    ///
    /// Its storage's.
    fn loaded(&self, kind: LoadKind) -> Result<()> {
        let _ = kind;
        Ok(())
    }
    /// The row of every entry, once each, read as taken.
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send>;
    /// Each row and the vector it holds, and each invariant of its
    /// structure found broken (RULES.md D1529).
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(&self) -> Result<crate::index::Contents>;
    /// The candidates of `ask` near `query`, (distance, row), nearest
    /// first, of the rows `filter` admits, if given.
    fn search(&self, query: &[f32], ask: &Ask, filter: Option<&mut dyn FnMut(u64) -> bool>) -> Result<Vec<(f32, u64)>>;
    /// Its live entries, if known.
    fn live(&self) -> Option<u64>;
    /// Whether maintenance is due.
    fn maintenance_due(&self) -> bool;
    /// Does the maintenance due, and whether it did any.
    fn maintain(&self) -> Result<bool>;
    /// Writes what it keeps in memory to its pages, for a checkpoint.
    fn flush(&self) -> Result<()>;
    /// Frees its pages, because it is dropped and nothing reads it again.
    fn free(&self) -> Result<()>;
    /// Takes the options of `desc` that change in place.
    fn retune(&self, desc: &IndexDesc);
    /// \[DESIGN\] (RULES.md D1580) The cuts of its search for `ask` near
    /// `query` into up to `most` parts. By default none, the search uncut.
    fn part_cuts(&self, query: &[f32], ask: &Ask, most: usize) -> Option<Vec<Vec<u8>>> {
        let _ = (query, ask, most);
        None
    }
    /// \[DESIGN\] (RULES.md D1580) Part `n` of that search cut at `cuts`,
    /// its candidates as `search` gives them, or none if it cannot cut it
    /// so, as by default.
    ///
    /// # Errors
    ///
    /// As `search`.
    fn part(
        &self,
        query: &[f32],
        ask: &Ask,
        filter: Option<&mut dyn FnMut(u64) -> bool>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<Vec<(f32, u64)>>> {
        let _ = (query, ask, filter, part);
        Ok(None)
    }
    /// \[DESIGN\] (RULES.md D1584) Whether its nearest reads are cut into
    /// shares of one whole walk (`index/shares.rs`). By default not.
    const WALKS: bool = false;
    /// \[DESIGN\] (RULES.md D1584) What its whole walk for `ask` expands and
    /// gives, of an engine that walks. By default none.
    fn walk(&self, ask: &Ask) -> Option<Walk> {
        let _ = ask;
        None
    }
    /// \[DESIGN\] (RULES.md D1584) As `Index::fingerprint`. By default none.
    fn fingerprint(&self) -> Option<u64> {
        None
    }
    /// \[DESIGN\] (RULES.md D1584) As `Index::structure_seq`. By default
    /// none.
    fn structure_seq(&self) -> Option<u64> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) As `Index::trained`. By default none.
    fn trained(&self) -> Option<(u64, Vec<u8>)> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) As `Index::logged`.
    fn logged(&self, generation: u64) {
        let _ = generation;
    }
    /// \[DESIGN\] (RULES.md D1580) As `Index::train_as`. By default refused.
    ///
    /// # Errors
    ///
    /// SQLCODE -916, as by default; the engine's.
    fn train_as(&self, state: &[u8]) -> Result<()> {
        let _ = state;
        Err(SqlError::new(Code::Corrupt, format!("[DESIGN] the {} index method trains nothing, so takes no trained state", Self::METHOD)))
    }
    /// \[DESIGN\] (RULES.md D1580) As `Index::follow`.
    fn follow(&self, following: bool) {
        let _ = following;
    }
    /// \[DESIGN\] (RULES.md D1580) As `Index::carried`. By default none.
    fn carried(&self) -> Option<Vec<u8>> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) As `Index::listed`. By default none.
    ///
    /// # Errors
    ///
    /// Its storage's.
    #[cfg(any(test, feature = "test-hooks"))]
    fn listed(&self) -> Result<Option<crate::index::Listed>> {
        Ok(None)
    }
}
