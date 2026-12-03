//! \[EXTENSION\] The HNSW index method, "hnsw". It is an approximate
//! nearest-neighbour index of one fixed-dimension vector column, over the
//! engine in `engine/hnsw.rs` [Malkov and Yashunin, TPAMI 2020], the
//! vector_standard's INMEMORY NEIGHBOR GRAPH (§10.1, §10.4). Its
//! options are in `options.rs`. What it shares with the other vector
//! methods is in `vector.rs`.
//!
//! Its graph is held in memory reserved of the database's budget
//! (RULES.md D38, the document's R10.7), and kept in the pages of the
//! method's file as an image and a log of changes since, appended as each
//! change is made, so the pages a checkpoint syncs reopen it without a
//! rebuild (R14.6). A checkpoint folds the log into a new image first.

pub mod options;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use self::options::options_of;
use super::vector::{
    Ask, Deferred, Engine, Held, Named, Place, VectorIndex, approximate_support, column_of, default_desc, located, plain, serves,
};
use super::{Index, IndexMethod, LoadKind, NearestQuery, NearestSupport, Walk};
use crate::catalog::{IndexDesc, TableDesc};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::MemoryPages;
use crate::engine::hnsw::{Hnsw, Search};
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::memory::Host;
use crate::storage::TableOption;
use crate::value::{CompOp, DataType};
use crate::vector::metric::Metrics;
use crate::vector::quantizer::Quantizers;
use crate::vector::single;

/// The name of `HnswMethod`.
pub const HNSW_METHOD: &str = "hnsw";

/// \[EXTENSION\] The HNSW index method, in one pager file.
pub struct HnswMethod {
    place: Place<Deferred<HnswEngine>>,
}

impl HnswMethod {
    /// Stores its indexes in the registered file of this buffer pool.
    pub fn new(pool: Arc<BufferPool>, file: FileId) -> HnswMethod {
        HnswMethod { place: Place::new(pool, file) }
    }

    /// Creates its budgeted memory file lazily, when the first index is
    /// made. A database attaches its memory budget before using it.
    pub fn in_memory() -> HnswMethod {
        HnswMethod { place: Place::in_memory() }
    }

    pub(crate) fn sharing(memory: Arc<MemoryPages>) -> HnswMethod {
        HnswMethod { place: Place::sharing(memory) }
    }

    /// Ordering by the metrics `metrics` gives, the database's.
    #[must_use]
    pub fn with_metrics(self, metrics: Metrics) -> HnswMethod {
        HnswMethod { place: self.place.with_metrics(metrics) }
    }

    /// Compressing by the quantizers `quantizers` gives, the database's.
    #[must_use]
    pub fn with_quantizers(self, quantizers: Quantizers) -> HnswMethod {
        HnswMethod { place: self.place.with_quantizers(quantizers) }
    }

    /// An index of `columns` as `desc` describes, made anew or, of a
    /// locator, opened.
    fn index(&self, columns: &[DataType], desc: &IndexDesc, locator: Option<&[u8]>) -> Result<Box<dyn Index>> {
        let column = column_of(HNSW_METHOD, columns)?;
        plain(HNSW_METHOD, desc)?;
        let o = options_of(desc, column.width());
        let named = Named { metric: &o.metric, quantizer: &o.quantizer, shared: o.shared };
        let (plugins, metric) = self.place.codec_plugins(&named, column, true)?;
        let (pool, file) = self.place.files()?;
        let budget = self.place.budget();
        let (ef, dims) = (o.config.ef_search, column.width());
        let engine = match locator {
            // [DESIGN] RULES.md D1495. Read on first use.
            Some(locator) => {
                let (meta, config) = (located(locator, column)?, o.config);
                Deferred::later(
                    meta,
                    Box::new(move || {
                        let opened = Hnsw::open(Arc::clone(&pool), (file, meta), &config, plugins.clone(), &budget)?;
                        HnswEngine::of(opened, ef, dims)
                    }),
                )
            }
            None => Deferred::now(HnswEngine::of(Hnsw::create(pool, file, &o.config, plugins, &budget)?, ef, dims)?),
        };
        let held = Held::new(engine);
        self.place.keep(&held);
        Ok(Box::new(VectorIndex::new(held, column, metric, o.shared)))
    }
}

impl IndexMethod for HnswMethod {
    /// Of a temporary table's instance too, in its pages (`index/temporary.rs`).
    fn temporary_indexes(&self) -> Option<&dyn crate::index::TemporaryIndexes> {
        Some(self)
    }
    fn supports_nearest(&self, query: &NearestQuery, columns: &[DataType]) -> NearestSupport {
        approximate_support(HNSW_METHOD, query, columns)
    }
    fn serves_metric(&self, index: &IndexDesc, call: &str) -> bool {
        let o = options_of(index, 0);
        self.metric(index).is_some_and(|m| serves(&m, o.shared.normalized, call))
    }
    fn metric(&self, index: &IndexDesc) -> Option<String> {
        self.place.metric_name(&options_of(index, 0).metric)
    }
    fn name(&self) -> &'static str {
        HNSW_METHOD
    }
    fn attach(&self, host: &Host) -> Result<()> {
        self.place.attach(host);
        Ok(())
    }
    /// No comparison, because vectors have no order (R3.11).
    fn supports(&self, _op: CompOp) -> bool {
        false
    }
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>> {
        self.index(columns, &default_desc(HNSW_METHOD), None)
    }
    fn open(&self, columns: &[DataType], locator: &[u8]) -> Result<Option<Box<dyn Index>>> {
        self.index(columns, &default_desc(HNSW_METHOD), Some(locator)).map(Some)
    }
    fn index_options(&self) -> Vec<TableOption> {
        options::options()
    }
    fn create_on(&self, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
        self.index(columns, on.1, None)
    }
    fn open_on(&self, columns: &[DataType], locator: &[u8], on: (&TableDesc, &IndexDesc)) -> Result<Option<Box<dyn Index>>> {
        self.index(columns, on.1, Some(locator)).map(Some)
    }
    fn checkpoint(&self) -> Result<()> {
        self.place.checkpoint()
    }
    fn fold(&self) -> Result<()> {
        self.place.fold()
    }
}

/// An HNSW graph as a vector index's engine, with its efSearch.
pub(crate) struct HnswEngine {
    hnsw: Hnsw,
    ef: AtomicUsize,
    dims: usize,
}

impl HnswEngine {
    /// The engine of `hnsw`, an index of a column of `dims` dimensions,
    /// searching with `ef` as its options set.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if its dimensions are not its column's.
    fn of(hnsw: Hnsw, ef: usize, dims: usize) -> Result<HnswEngine> {
        if hnsw.dims() != dims {
            return Err(SqlError::new(Code::Corrupt, "[DESIGN] an HNSW index's dimensions differ from its column's"));
        }
        Ok(HnswEngine { hnsw, ef: AtomicUsize::new(ef), dims })
    }
}

impl Engine for HnswEngine {
    const METHOD: &'static str = HNSW_METHOD;
    const LIST_OPTION: &'static str = options::EF_SEARCH;
    const LINKED: bool = true;
    fn meta(&self) -> PageId {
        self.hnsw.meta()
    }
    fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        self.hnsw.insert(vector, row)
    }
    fn remove(&self, vector: &[f32], row: u64) -> Result<()> {
        self.hnsw.remove(vector, row)
    }
    fn rows(&self, vector: &[f32]) -> Result<Vec<u64>> {
        self.hnsw.rows(vector)
    }
    fn holds(&self, vector: &[f32], row: u64) -> Result<bool> {
        self.hnsw.holds(vector, row)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        self.hnsw.load_on(entries, spread)
    }
    // [DESIGN] (RULES.md D1569) A whole load that trains a quantizer takes
    // every vector before it links any. It trains in pieces on the fill's
    // workers and then links its pieces beside one another.
    fn spreads(&self, kind: LoadKind) -> bool {
        kind == LoadKind::Whole && self.hnsw.has_quantizer()
    }
    // [DESIGN] (RULES.md D1565) Its inserts search and choose with no lock
    // held and publish under the graph's (`engine/hnsw/log.rs`), so they
    // run at once. A whole load is so too, unless it first trains a
    // quantizer on every vector, and ends as that load does, its image
    // written.
    fn concurrent(&self, kind: LoadKind) -> bool {
        match kind {
            LoadKind::BesideWriters => true,
            LoadKind::Whole => !self.hnsw.has_quantizer(),
        }
    }
    fn loaded(&self, kind: LoadKind) -> Result<()> {
        match kind {
            LoadKind::BesideWriters => Ok(()),
            LoadKind::Whole => self.hnsw.save(),
        }
    }
    // Its quantizer trained and its nodes recoded as a build ends, on the
    // fill's workers, once it holds HNSW.TRAIN_AT nodes (RULES.md D1565,
    // D1584).
    fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        self.hnsw.train_built(spread)
    }
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
        self.hnsw.entries()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(&self) -> Result<crate::index::Contents> {
        let (held, broken) = self.hnsw.held()?;
        Ok(crate::index::contents::of_vectors(held, broken))
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn kept_vector(&self, vector: &[f32]) -> Result<Option<Vec<f32>>> {
        self.hnsw.kept_vector(vector).map(Some)
    }
    fn search(&self, query: &[f32], ask: &Ask, filter: Option<&mut dyn FnMut(u64) -> bool>) -> Result<Vec<(f32, u64)>> {
        let ef = ask.list(self.ef.load(Ordering::Relaxed));
        let s = Search { ef: Some(ef), probes: None, filter, exact: None };
        match ask.radius {
            Some(radius) => self.hnsw.range(query, single(radius), s),
            None => self.hnsw.nearest(query, ask.wanted, s),
        }
    }
    fn live(&self) -> Option<u64> {
        self.hnsw.counts().ok().and_then(|(live, _)| u64::try_from(live).ok())
    }
    fn maintenance_due(&self) -> bool {
        self.hnsw.maintenance_due()
    }
    fn maintain(&self) -> Result<bool> {
        self.hnsw.maintain()
    }
    fn flush(&self) -> Result<()> {
        self.hnsw.save()
    }
    fn fold(&self) -> Result<()> {
        self.hnsw.fold()
    }
    fn free(&self) -> Result<()> {
        self.hnsw.free()
    }
    fn retune(&self, desc: &IndexDesc) {
        let o = options_of(desc, self.dims);
        self.hnsw.tune(&o.config);
        self.ef.store(o.config.ef_search, Ordering::Relaxed);
    }
    // Its graph's, alike on every copy, as the log holds its links
    // (RULES.md D1584).
    fn fingerprint(&self) -> Option<u64> {
        self.hnsw.fingerprint().ok()
    }
    // The sequence of its graph's last change logged or applied (D1584).
    fn structure_seq(&self) -> Option<u64> {
        Some(self.hnsw.structure_seq())
    }
    // [DESIGN] (RULES.md D1584) A beam walk has no part a member walks
    // alone, so each part walks it whole and keeps its share.
    const WALKS: bool = true;
    // Its efSearch expanded, and the rows `nearest` gives, those wanted or
    // more of a codec it re-ranks; of a radius, its efSearch.
    fn walk(&self, ask: &Ask) -> Option<Walk> {
        let ef = ask.list(self.ef.load(Ordering::Relaxed));
        let given = if ask.radius.is_some() { ef } else { self.hnsw.given(ask.wanted) };
        Some(Walk { expanded: ef.max(given), given })
    }
    // The log holds its graph change by change, unless it lost the
    // stream (RULES.md D1584).
    fn logs_structure(&self) -> bool {
        !self.hnsw.lost()
    }
    fn follow(&self, following: bool) {
        self.hnsw.follow(following);
    }
    fn link_to(&self, sink: Option<Arc<dyn crate::engine::linked::LinkSink>>, whole: bool) -> Result<()> {
        self.hnsw.link_to(sink, whole)
    }
    fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<crate::engine::linked::Applied> {
        self.hnsw.apply_linked(first, deltas)
    }
    fn begin_run(&self) {
        self.hnsw.begin_run();
    }
    fn await_whole(&self) {
        self.hnsw.await_whole();
    }
    fn awaits_whole(&self) -> bool {
        self.hnsw.lost()
    }
    fn whole_run(&self) -> Option<bool> {
        self.hnsw.whole_run()
    }
    #[cfg(feature = "test-hooks")]
    fn scramble_structure(&self) {
        self.hnsw.scramble_lists();
    }
}
