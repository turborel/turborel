//! \[EXTENSION\] What a vector index method's engine does, in the terms
//! of `Index`, for `VectorIndex`. Each method (DiskANN, HNSW, IVF) adapts
//! its engine to it.

use std::sync::Arc;

use super::super::ask::Ask;
use super::EngineRounds;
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
    /// \[DESIGN\] (RULES.md D1584) Whether the log holds its structure
    /// change by change, as `logs_structure` says of one that never lost
    /// the stream. A deferred engine not yet opened answers by it.
    const LINKED: bool = false;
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
    /// \[DESIGN\] (RULES.md D2753) Whether `row` has an entry under
    /// `vector`, as `rows` would give it, by a look up of the row's entry
    /// whose cost does not grow with the rows that share the vector, nor
    /// with the entries the engine holds.
    fn holds(&self, vector: &[f32], row: u64) -> Result<bool>;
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
    /// \[DESIGN\] (RULES.md D1565) As `ConcurrentLoad::train`, and whether
    /// it trained. By default nothing.
    ///
    /// # Errors
    ///
    /// The engine's, training, and the spread's.
    fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        let _ = spread;
        Ok(false)
    }
    /// The row of every entry, once each, read as taken.
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send>;
    /// Each row and the vector it holds, and each invariant of its
    /// structure found broken (RULES.md D1529).
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(&self) -> Result<crate::index::Contents>;
    /// `vector` as it would keep it, read back of its code under its
    /// codebook if it codes its vectors, for a test to compare with what
    /// it holds (RULES.md D1584). None if it says nothing of it.
    #[cfg(any(test, feature = "test-hooks"))]
    fn kept_vector(&self, _vector: &[f32]) -> Result<Option<Vec<f32>>> {
        Ok(None)
    }
    /// Each entry whose code, kept apart from its vector, is not its
    /// vector's under its codebook (RULES.md D1584). None if it keeps no
    /// code apart.
    #[cfg(any(test, feature = "test-hooks"))]
    fn codes_apart(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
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
    /// Writes anew, as a checkpoint begins, what an open would otherwise
    /// rebuild at more cost, with writers going on (RULES.md D2753). By
    /// default, nothing, for an engine whose open rebuilds nothing.
    ///
    /// # Errors
    ///
    /// The buffer pool's. What its pages held then stands.
    fn fold(&self) -> Result<()> {
        Ok(())
    }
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
    /// \[DESIGN\] (RULES.md D1580) Its search of the k nearest in rounds,
    /// if it searches so (`rounds.rs`). By default none.
    fn rounds(&self) -> Option<&dyn EngineRounds> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580, D1518) As `Index::nearest_round`, of
    /// `ask`. By default none.
    fn round(&self, ask: &Ask) -> Option<crate::index::Round> {
        let _ = ask;
        None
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
    /// \[DESIGN\] (RULES.md D1584) Whether the log holds its structure
    /// change by change, so a copy applies its changes and recomputes none.
    /// A replay then neither builds it from its table's rows nor mends it.
    /// By default, no.
    fn logs_structure(&self) -> bool {
        false
    }
    /// \[DESIGN\] (RULES.md D1584) Gives it `sink`, which takes the changes
    /// of its structure from now on, or none. If `whole`, the sink's first
    /// run is the whole structure, which a copy takes in place of whatever
    /// it held, as an index just built is logged. By default, nothing.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    fn link_to(&self, _sink: Option<Arc<dyn crate::engine::linked::LinkSink>>, _whole: bool) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] (RULES.md D1584) Applies the changes of its structure
    /// `deltas`, numbered from `first`, that another copy logged. It says
    /// whether it lost the stream of them, as a change of a part it never
    /// held, so it waits for a run of the whole structure. By default
    /// refused.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if its structure is not logged, or `deltas` are
    /// malformed. Its storage's.
    fn apply_linked(&self, _first: u64, _deltas: &[u8]) -> Result<crate::engine::linked::Applied> {
        Err(SqlError::new(Code::Corrupt, "[DESIGN] a change of structure is logged of an index that logs none"))
    }
    /// \[DESIGN\] (RULES.md D1584) As `Index::begin_run`. By default nothing.
    fn begin_run(&self) {}
    /// \[DESIGN\] (RULES.md D1584) Makes it wait for a run of its whole
    /// structure, as an index built again of its rows in place of one that
    /// lost the stream. By default, nothing.
    fn await_whole(&self) {}
    /// \[DESIGN\] (RULES.md D1584) None if it applied no run of its whole
    /// structure from the log, else whether the last it began ended, so a
    /// run a crash cut short is told from one applied whole. By default,
    /// none.
    fn whole_run(&self) -> Option<bool> {
        None
    }
    /// \[DESIGN\] (RULES.md D1584) Whether it waits for a run of its whole
    /// structure (`await_whole`). By default, never.
    fn awaits_whole(&self) -> bool {
        false
    }
    /// Empties the lists of its structure, as a copy whose pages were
    /// damaged holds lists its primary never held. By default, nothing.
    #[cfg(feature = "test-hooks")]
    fn scramble_structure(&self) {}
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
