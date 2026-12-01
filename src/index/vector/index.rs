//! \[EXTENSION\] One `Index` over any of the vector engines (DiskANN,
//! HNSW, IVF), each adapted by its method to `Engine`.
//!
//! Its entries are counted (RULES.md D29). The engines count each
//! (vector, row) pair, so a row's versions of one vector are one entry
//! counted twice, and of two vectors, two. A null is not indexed (the
//! vector_standard R10.6), so inserting or removing one changes
//! nothing. Writes go through the engines, each of which orders its
//! changes so a failure leaves none (D19).
//!
//! An approximate search (`Index::approximate`, RULES.md D94) asks
//! the engine with no lock of this layer held. A filter of the query's
//! condition is called by the engine's search outside its own locks too,
//! as `RowFilter` requires. Its first error ends the search and is
//! returned. The candidates are given once a row, nearest first, their
//! memory reserved of the budget. If it or the engine's search memory
//! cannot be had, the search declines and the executor reads the table.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use super::ask::Ask;
use super::column::{Column, entry_key, projection, refused};
use super::options::{Shared, shared_of, unit_radius};
use super::place::Measured;
use crate::bytes::{Put, Reader};
use crate::catalog::{IndexDesc, TableDesc};
use crate::disk::pager::PageId;
use crate::engine::spread::{Alone, Spread};
use crate::error::{Code, Result, SqlError};
use crate::index::{
    ConcurrentLoad, Entries, Index, IndexSizes, Key, KeyOrder, KeyProjection, LoadKind, NearestQuery, NeighbourEntries, Probe, RowFilter,
    SpreadLoad,
};
use crate::memory::MemoryBudget;
use crate::spill::{Area, WorkAreas};
use crate::storage::RowId;
use crate::sync::lock;
use crate::value::Value;
use crate::vector::metric::{EUCLIDEAN_SQUARED, L2_SQUARED, VectorMetric, spot_check};

mod parts;

/// The version of a vector index's locator.
const LOCATOR_VERSION: u8 = 1;
/// What a search's candidates reserve their memory as.
const CANDIDATES: &str = "an approximate search's candidates";
/// Bytes a candidate costs, near enough, for its distance, key and row.
/// The sparse inverted index's candidates cost as much.
pub(crate) const CANDIDATE_BYTES: usize = 64;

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
    /// \[DESIGN\] (RULES.md D1584) Makes it wait for a run of its whole
    /// structure, as an index built again of its rows in place of one that
    /// lost the stream. By default, nothing.
    fn await_whole(&self) {}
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

/// An engine and whether its index was dropped. When the last reference
/// is let go, a dropped one frees its pages.
pub(crate) struct Held<E: Engine> {
    /// The engine.
    pub(crate) engine: E,
    discarded: AtomicBool,
}

impl<E: Engine> Held<E> {
    /// `engine`, not dropped.
    pub(crate) fn new(engine: E) -> Arc<Held<E>> {
        Arc::new(Held { engine, discarded: AtomicBool::new(false) })
    }

    /// Whether its index was dropped.
    pub(crate) fn discarded(&self) -> bool {
        self.discarded.load(Ordering::Acquire)
    }
}

impl<E: Engine> Drop for Held<E> {
    fn drop(&mut self) {
        if self.discarded() {
            // The last reader has let it go. A failure leaks pages only,
            // and Drop cannot report it.
            let _ = self.engine.free();
        }
    }
}

/// \[EXTENSION\] An index of a vector index method.
pub(crate) struct VectorIndex<E: Engine> {
    held: Arc<Held<E>>,
    column: Column,
    /// The metric it orders by, upper case.
    metric: String,
    /// The metric `measured` names, whose declared properties are
    /// spot-checked on a sample when the index is built (R8.3).
    measuring: Arc<dyn VectorMetric>,
    /// The metric its engine measures by. It is `metric`, or of a column
    /// declared normalized, the one it orders as there (`options.rs`).
    measured: String,
    /// Whether its column is declared normalized.
    normalized: bool,
    /// Its TARGET_ACCURACY, 0 for none (`Shared::accuracy`), changed in
    /// place by ALTER INDEX.
    accuracy: AtomicU8,
    projection: Arc<dyn KeyProjection>,
    /// The vectors a load of inserts at once keeps to spot-check its
    /// metric on, as they come (`ConcurrentLoad`).
    sample: Mutex<Vec<Value>>,
}

impl<E: Engine> VectorIndex<E> {
    /// An index of `column` ordered by the metric `by` names first
    /// and measured by the one it holds, over `held`, its shared options
    /// `shared`.
    pub(crate) fn new(held: Arc<Held<E>>, column: Column, by: Measured, shared: Shared) -> VectorIndex<E> {
        let Measured { metric: measuring, names: (metric, measured) } = by;
        VectorIndex {
            held,
            column,
            metric,
            measuring,
            measured,
            normalized: shared.normalized,
            accuracy: AtomicU8::new(shared.accuracy.unwrap_or(0)),
            projection: projection(),
            sample: Mutex::new(Vec::new()),
        }
    }

    fn engine(&self) -> &E {
        &self.held.engine
    }

    /// The declared properties of a metric not built in checked on
    /// `sample`, the first vectors the index is built of (R8.3). The
    /// built-in metrics' properties are their tests'.
    ///
    /// # Errors
    ///
    /// VEC-0021, SQLCODE -910, if one fails.
    fn spot_checked(&self, sample: &[Value]) -> Result<()> {
        if crate::vector::is_built_in(self.measuring.name()) {
            return Ok(());
        }
        let views = sample.iter().map(crate::vector::vector).collect::<Result<Vec<_>>>()?;
        spot_check(&*self.measuring, &views)
    }

    /// The vector of `key`, or none for a null.
    ///
    /// # Errors
    ///
    /// SQLCODE -301 for a vector of a norm other than 1 if the column is
    /// declared normalized (R13.1), and -900 for a key that is no vector
    /// of the column's shape.
    fn floats(&self, key: &Key) -> Result<Option<Vec<f32>>> {
        let [value] = key.0.as_slice() else { return Err(refused(E::METHOD, "was given a key of more than one column")) };
        let normalized = || crate::vector::vector(value).map(|v| v.normalized);
        if self.normalized && !value.is_null() && !normalized()? {
            let message = format!(
                "[EXTENSION] a {} index declares its column NORMALIZED (R13.1), and takes no vector whose norm is not 1",
                E::METHOD
            );
            return Err(SqlError::new(Code::Data, message));
        }
        self.column.floats(E::METHOD, value)
    }

    /// The radius, of a call of metric `call` and query `q`, in the
    /// terms of the metric the engine measures by. Over a column declared
    /// normalized it is carried to EUCLIDEAN's (`options::unit_radius`).
    /// EUCLIDEAN's and EUCLIDEAN_SQUARED's differ by a square.
    fn radius(&self, call: &str, radius: f64, q: &[f32]) -> f64 {
        let squared = |m: &str| m.eq_ignore_ascii_case(EUCLIDEAN_SQUARED) || m.eq_ignore_ascii_case(L2_SQUARED);
        let norm = q.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>().sqrt();
        if let Some(euclidean) = unit_radius(call, radius, norm).filter(|_| self.normalized) {
            return if squared(&self.measured) { euclidean * euclidean } else { euclidean };
        }
        match (squared(&self.measured), squared(call)) {
            (true, false) => radius.max(0.0_f64) * radius.max(0.0_f64),
            (false, true) => radius.max(0.0_f64).sqrt(),
            (true, true) | (false, false) => radius,
        }
    }
}

impl<E: Engine> Index for VectorIndex<E> {
    fn approximate(
        self: Arc<Self>,
        query: &NearestQuery,
        budget: &Arc<MemoryBudget>,
        filter: Option<&mut dyn RowFilter>,
    ) -> Result<Option<NeighbourEntries>> {
        let Some(found) = self.candidates(query, filter)? else { return Ok(None) };
        Ok(self.streamed(found, budget))
    }
    // The lists it probes, of an engine that cuts them (RULES.md D1580).
    fn nearest_cuts(&self, query: &NearestQuery, most: usize) -> Option<Vec<Vec<u8>>> {
        self.part_cuts(query, most)
    }
    fn nearest_part(
        self: Arc<Self>,
        query: &NearestQuery,
        budget: &Arc<MemoryBudget>,
        filter: Option<&mut dyn RowFilter>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<NeighbourEntries>> {
        let Some(found) = self.part(query, filter, part)? else { return Ok(None) };
        Ok(self.streamed(found, budget))
    }
    fn fingerprint(&self) -> Option<u64> {
        self.engine().fingerprint()
    }
    fn structure_seq(&self) -> Option<u64> {
        self.engine().structure_seq()
    }
    fn trained(&self) -> Option<(u64, Vec<u8>)> {
        self.engine().trained()
    }
    fn logged(&self, generation: u64) {
        self.engine().logged(generation);
    }
    fn train_as(&self, state: &[u8]) -> Result<()> {
        self.engine().train_as(state)
    }
    fn follow(&self, following: bool) {
        self.engine().follow(following);
    }
    fn logs_structure(&self) -> bool {
        self.engine().logs_structure()
    }
    fn link_to(&self, sink: Option<Arc<dyn crate::engine::linked::LinkSink>>, whole: bool) -> Result<()> {
        self.engine().link_to(sink, whole)
    }
    fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<crate::engine::linked::Applied> {
        self.engine().apply_linked(first, deltas)
    }
    fn await_whole(&self) {
        self.engine().await_whole();
    }
    fn awaits_whole(&self) -> bool {
        self.engine().awaits_whole()
    }
    #[cfg(feature = "test-hooks")]
    fn scramble_structure(&self) {
        self.engine().scramble_structure();
    }
    fn carried(&self) -> Option<Vec<u8>> {
        self.engine().carried()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn listed(&self) -> Result<Option<crate::index::Listed>> {
        self.engine().listed()
    }
    fn key_projection(&self) -> Option<Arc<dyn KeyProjection>> {
        Some(Arc::clone(&self.projection))
    }
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        match self.floats(&key)? {
            Some(v) => self.engine().insert(&v, row),
            None => Ok(()),
        }
    }
    fn insert_alone(&self, key: Key, row: RowId) -> Result<bool> {
        self.insert(key, row)?;
        // No UNIQUE index of a vector method is made.
        Ok(false)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, _work: (&WorkAreas, Area)) -> Result<()> {
        self.whole(entries, &Alone)
    } // A CREATE INDEX build's: inserted one by one, as by default, and its
    // metric spot-checked as at a load (R8.3).
    fn load_beside_writers(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, _work: (&WorkAreas, Area)) -> Result<()> {
        let mut sample: Vec<Value> = Vec::new();
        for entry in entries {
            let (key, row) = entry?;
            kept(&key, &mut sample);
            self.insert(key, row)?;
        }
        self.spot_checked(&sample)
    }
    fn concurrent_load(&self, kind: LoadKind) -> Option<&dyn ConcurrentLoad> {
        let load: &dyn ConcurrentLoad = self;
        self.engine().concurrent(kind).then_some(load)
    }
    fn spread_load(&self, kind: LoadKind) -> Option<&dyn SpreadLoad> {
        let load: &dyn SpreadLoad = self;
        self.engine().spreads(kind).then_some(load)
    }
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        match self.floats(key)? {
            Some(v) => self.engine().remove(&v, row),
            None => Ok(()),
        }
    }
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        match self.floats(key)? {
            Some(v) => self.engine().rows(&v),
            None => Ok(Vec::new()),
        }
    }
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        match probe {
            Probe::All => self.engine().live().and_then(|n| usize::try_from(n).ok()),
            Probe::Columns(_)
            | Probe::Compare { .. }
            | Probe::Prefix { .. }
            | Probe::Range { .. }
            | Probe::Predicate { .. }
            | Probe::Xml(_) => None,
        }
    }
    fn distinct_keys(&self) -> Option<f64> {
        self.engine().live().and_then(|n| u32::try_from(n).ok()).map(f64::from)
    }
    /// Its live vectors, its entries (RULES.md D522).
    fn sizes(&self) -> IndexSizes {
        IndexSizes { entries: self.engine().live(), ..IndexSizes::default() }
    }
    fn maintenance_due(&self) -> bool {
        self.engine().maintenance_due()
    }
    fn maintain(&self) -> Result<bool> {
        self.engine().maintain()
    }
    // Each row and vector its engine holds, and the invariants it finds broken.
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(self: Arc<Self>) -> Result<crate::index::Contents> {
        self.engine().contents()
    }
    fn search(self: Arc<Self>, probe: &Probe, _order: KeyOrder) -> Entries {
        match probe {
            Probe::All => {
                let rows = self.engine().entries();
                let key = entry_key();
                // A row's entries of two vectors, as two of its versions
                // hold, are one pair of the projected key, given once
                // (D85, D443); the engine gives them in no order of row,
                // so the rows given are kept.
                let mut given = std::collections::HashSet::new();
                let once = rows.filter(move |row| match row {
                    Ok(row) => given.insert(*row),
                    Err(_) => true,
                });
                Box::new(once.map(move |row| {
                    let _held = &self;
                    row.map(|row| (key.clone(), row))
                }))
            }
            Probe::Columns(_)
            | Probe::Compare { .. }
            | Probe::Prefix { .. }
            | Probe::Range { .. }
            | Probe::Predicate { .. }
            | Probe::Xml(_) => {
                Box::new(std::iter::once(Err(refused(E::METHOD, "answers every entry and approximate searches, no comparison (R3.11)"))))
            }
        }
    }
    fn locator(&self) -> Vec<u8> {
        locator(self.engine().meta(), self.column)
    }
    fn discard(&self) {
        self.held.discarded.store(true, Ordering::Release);
    }
    fn reconfigure(&self, on: (&TableDesc, &IndexDesc)) {
        let group = E::METHOD.to_ascii_uppercase();
        self.accuracy.store(shared_of(on.1, &group, E::LIST_OPTION).accuracy.unwrap_or(0), Ordering::Relaxed);
        self.engine().retune(on.1);
    }
}

/// \[DESIGN\] (RULES.md D1565) A load of its engine's inserts at once,
/// each entry inserted as `load_beside_writers` inserts it, its metric
/// spot-checked on the first vectors to come.
impl<E: Engine> ConcurrentLoad for VectorIndex<E> {
    fn add(&self, (key, row): (Key, RowId)) -> Result<()> {
        kept(&key, &mut *lock(&self.sample)?);
        self.insert(key, row)
    }
    // Runs of `INSERT_RUN` entries, so an engine takes its locks once a run,
    // and the vectors kept to spot-check taken once a part.
    fn add_each(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, added: &mut u64) -> Result<()> {
        let (mut run, mut taken, mut sample) = (Vec::with_capacity(INSERT_RUN), 0_u64, Vec::new());
        for entry in entries {
            let (key, row) = entry?;
            kept(&key, &mut sample);
            if let Some(v) = self.floats(&key)? {
                run.push((v, row));
            }
            taken = taken.saturating_add(1);
            if run.len() >= INSERT_RUN {
                self.engine().insert_run(&run)?;
                run.clear();
                *added = added.saturating_add(std::mem::take(&mut taken));
            }
        }
        self.engine().insert_run(&run)?;
        *added = added.saturating_add(taken);
        let mut kept_all = lock(&self.sample)?;
        let room = SPOT_SAMPLE.saturating_sub(kept_all.len());
        kept_all.extend(sample.into_iter().take(room));
        Ok(())
    }
    fn finish(&self, kind: LoadKind) -> Result<()> {
        self.engine().loaded(kind)?;
        let sample = std::mem::take(&mut *lock(&self.sample)?);
        self.spot_checked(&sample)
    }
}

/// \[DESIGN\] (RULES.md D1569) A whole load whose engine's passes run on a
/// fill's workers, the entries taken as `Index::load` takes them.
impl<E: Engine> SpreadLoad for VectorIndex<E> {
    fn load_spread(
        &self,
        kind: LoadKind,
        entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>,
        work: (&WorkAreas, Area),
        spread: &dyn Spread,
    ) -> Result<()> {
        match kind {
            LoadKind::Whole => self.whole(entries, spread),
            LoadKind::BesideWriters => self.load_beside_writers(entries, work),
        }
    }
}

impl<E: Engine> VectorIndex<E> {
    /// Builds it, empty, of `entries`, the vector of each kept to spot-check
    /// its metric on (R8.3), its engine's pieces run by `spread`.
    ///
    /// # Errors
    ///
    /// The entries', the engine's load's and the spot check's.
    fn whole(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, spread: &dyn Spread) -> Result<()> {
        let mut sample: Vec<Value> = Vec::new();
        {
            let mut vectors = entries.filter_map(|entry| {
                let read = entry.and_then(|(key, row)| {
                    kept(&key, &mut sample);
                    Ok((self.floats(&key)?, row))
                });
                match read {
                    Ok((Some(v), row)) => Some(Ok((v, row))),
                    Ok((None, _)) => None,
                    Err(error) => Some(Err(error)),
                }
            });
            self.engine().load(&mut vectors, spread)?;
        }
        self.spot_checked(&sample)
    }
}

/// \[DESIGN\] (RULES.md D1565) The entries a worker of a fill inserts as one
/// run. An IVF index's insert beside writers takes its lock for each
/// entry, under a microsecond of appending, and a degree 4 build of
/// 2,000,000 so made spent most of its time waiting on the lock and waking
/// (futex and the scheduler's spin lock as profiled), slower than one
/// thread. A run takes the lock once. A sweep of that build of 2,000,000
/// vectors of 16 dimensions on four threads, at runs of 256, 1,024 and
/// 4,096, found each longer run faster, the last over twice one thread's
/// speed. So 4,096 is kept. A writer beside waits at most one run's
/// appends, about 2 ms, and a run holds its vectors, 4 bytes an element,
/// about 1 MB at 16 dimensions with its placements, small beside the work
/// area.
const INSERT_RUN: usize = 4_096;

/// \[DESIGN\] How many vectors a build keeps to spot-check its metric on
/// (R8.3). The check measures every triple, so it stays small.
const SPOT_SAMPLE: usize = 8;

/// Keeps the vector of `key` in `sample`, while it holds fewer than
/// `SPOT_SAMPLE`.
fn kept(key: &Key, sample: &mut Vec<Value>) {
    if sample.len() < SPOT_SAMPLE
        && let Some(value) = key.0.first().filter(|v| !v.is_null())
    {
        sample.push(value.clone());
    }
}

/// The locator of the index whose meta page is `meta`, of `column`. It
/// holds its version, the column's format and dimensions, and the page.
pub(crate) fn locator(meta: PageId, column: Column) -> Vec<u8> {
    let mut out = vec![LOCATOR_VERSION, column.element.code()];
    out.put_u32(column.dims);
    out.put_u64(meta.0);
    out
}

/// The meta page `locator` names, of an index of `column`.
///
/// # Errors
///
/// SQLCODE -916 for a locator of another version or column, or malformed.
pub(crate) fn located(locator: &[u8], column: Column) -> Result<PageId> {
    let mut r = Reader::new(locator, "vector index locator");
    if r.u8()? != LOCATOR_VERSION {
        return Err(r.corrupt("its version is unknown"));
    }
    if r.u8()? != column.element.code() || r.u32()? != column.dims {
        return Err(r.corrupt("its column's format or dimensions differ"));
    }
    let meta = PageId(r.u64()?);
    r.finish()?;
    Ok(meta)
}
