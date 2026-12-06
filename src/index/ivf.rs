//! \[EXTENSION\] The IVF index method, "ivf". It is an approximate
//! nearest-neighbour index of one fixed-dimension vector column, its
//! vectors in lists by their nearest k-means centroid, over the engine in
//! `engine/ivf.rs` (vector_standard's NEIGHBOR PARTITIONS,
//! §10.1, §10.4). Its options are in `options.rs`. What it shares with
//! the other vector methods is in `vector.rs`.
//!
//! Its lists are pages of the method's file, written through as each
//! change is made. Only its centroids, its lists' directory and a map of
//! its entries are in memory, reserved of the database's budget (RULES.md
//! D38). A checkpoint writes the directory's records, then syncs the
//! file. It is not a graph, so it may order by a metric that is not a true
//! one, DOT among them (R8.2 binds graph indexes alone).

pub mod options;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use self::options::options_of;
use super::vector::{
    Ask, Deferred, Engine, EngineRounds, Held, Named, Place, VectorIndex, approximate_support, column_of, default_desc, located, plain,
    serves,
};
use super::{Index, IndexMethod, LoadKind, NearestQuery, NearestSupport, Round};
use crate::catalog::{IndexDesc, TableDesc};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::MemoryPages;
use crate::engine::hnsw::Search;
use crate::engine::ivf::{AUTO_PROBE_SHARE, Ivf, Rounded, Wanted, Widened};
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::memory::Host;
use crate::storage::{TableOption, Tally};
use crate::value::{CompOp, DataType};
use crate::vector::metric::Metrics;
use crate::vector::quantizer::Quantizers;
use crate::vector::single;

/// The name of `IvfMethod`.
pub const IVF_METHOD: &str = "ivf";

/// \[EXTENSION\] The IVF index method, in one pager file.
pub struct IvfMethod {
    place: Place<Deferred<IvfEngine>>,
}

impl IvfMethod {
    /// Stores its indexes in the registered file of this buffer pool.
    pub fn new(pool: Arc<BufferPool>, file: FileId) -> IvfMethod {
        IvfMethod { place: Place::new(pool, file) }
    }

    /// Creates its budgeted memory file lazily, when the first index is
    /// made. A database attaches its memory budget before using it.
    pub fn in_memory() -> IvfMethod {
        IvfMethod { place: Place::in_memory() }
    }

    pub(crate) fn sharing(memory: Arc<MemoryPages>) -> IvfMethod {
        IvfMethod { place: Place::sharing(memory) }
    }

    /// Ordering by the metrics `metrics` gives, the database's.
    #[must_use]
    pub fn with_metrics(self, metrics: Metrics) -> IvfMethod {
        IvfMethod { place: self.place.with_metrics(metrics) }
    }

    /// Compressing by the quantizers `quantizers` gives, the database's.
    #[must_use]
    pub fn with_quantizers(self, quantizers: Quantizers) -> IvfMethod {
        IvfMethod { place: self.place.with_quantizers(quantizers) }
    }

    /// An index of `columns` as `desc` describes, made anew or, of a
    /// locator, opened.
    fn index(&self, columns: &[DataType], desc: &IndexDesc, locator: Option<&[u8]>) -> Result<Box<dyn Index>> {
        let column = column_of(IVF_METHOD, columns)?;
        plain(IVF_METHOD, desc)?;
        let o = options_of(desc, column.width());
        let named = Named { metric: &o.metric, quantizer: &o.quantizer, shared: o.shared };
        let (plugins, metric) = self.place.codec_plugins(&named, column, false)?;
        let (pool, file) = self.place.files()?;
        let budget = self.place.budget();
        let (probes, dims) = (o.config.probes, column.width());
        let engine = match locator {
            // [DESIGN] RULES.md D1495. Read on first use.
            Some(locator) => {
                let (meta, config) = (located(locator, column)?, o.config);
                Deferred::later(
                    meta,
                    Box::new(move || {
                        let opened = Ivf::open(Arc::clone(&pool), (file, meta), &config, plugins.clone(), &budget)?;
                        IvfEngine::of(opened, probes, dims)
                    }),
                )
            }
            None => Deferred::now(IvfEngine::of(Ivf::create(pool, file, &o.config, plugins, &budget)?, probes, dims)?),
        };
        let held = Held::new(engine);
        self.place.keep(&held);
        Ok(Box::new(VectorIndex::new(held, column, metric, o.shared)))
    }
}

impl IndexMethod for IvfMethod {
    /// Of a temporary table's instance too, in its pages (`index/temporary.rs`).
    fn temporary_indexes(&self) -> Option<&dyn crate::index::TemporaryIndexes> {
        Some(self)
    }
    fn supports_nearest(&self, query: &NearestQuery, columns: &[DataType]) -> NearestSupport {
        approximate_support(IVF_METHOD, query, columns)
    }
    fn serves_metric(&self, index: &IndexDesc, call: &str) -> bool {
        let o = options_of(index, 0);
        self.metric(index).is_some_and(|m| serves(&m, o.shared.normalized, call))
    }
    fn metric(&self, index: &IndexDesc) -> Option<String> {
        self.place.metric_name(&options_of(index, 0).metric)
    }
    fn name(&self) -> &'static str {
        IVF_METHOD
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
        self.index(columns, &default_desc(IVF_METHOD), None)
    }
    fn open(&self, columns: &[DataType], locator: &[u8]) -> Result<Option<Box<dyn Index>>> {
        self.index(columns, &default_desc(IVF_METHOD), Some(locator)).map(Some)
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
}

/// An IVF index as a vector index's engine, with its NPROBE.
pub(crate) struct IvfEngine {
    ivf: Ivf,
    probes: AtomicUsize,
    dims: usize,
}

impl IvfEngine {
    /// The engine of `ivf`, an index of a column of `dims` dimensions,
    /// searching with `probes` as its options set.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if its dimensions are not its column's.
    fn of(ivf: Ivf, probes: usize, dims: usize) -> Result<IvfEngine> {
        if ivf.dims() != dims {
            return Err(SqlError::new(Code::Corrupt, "[DESIGN] an IVF index's dimensions differ from its column's"));
        }
        Ok(IvfEngine { ivf, probes: AtomicUsize::new(probes), dims })
    }

    /// The lists a search of `ask` probes, its own count, else the least
    /// the index measured for its accuracy (RULES.md D1580), else the
    /// index's NPROBE, else one in eight. A search within a radius by a
    /// metric that meets no triangle inequality probes at least the
    /// index's NPROBE or one in eight where it takes an accuracy's count,
    /// as the index measures the ten nearest and no range. By any other
    /// metric it reads the lists its covering radii leave open, as
    /// `Ask::reach` asks (RULES.md D3930).
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    fn probed(&self, ask: &Ask) -> Result<usize> {
        let (lists, _) = self.ivf.shape()?;
        let own = match self.probes.load(Ordering::Relaxed) {
            0 => lists.div_ceil(AUTO_PROBE_SHARE),
            set => set,
        };
        let measured = |accuracy: u8| self.ivf.probes_for(accuracy);
        Ok(match ask.radius {
            None => ask.probes(lists, own, &measured),
            Some(_) => ask.probes(lists, own, &|accuracy| measured(accuracy).map(|probes| probes.max(own))),
        })
    }
}

/// \[DESIGN\] (RULES.md D1580) A search of the k nearest in rounds, a list
/// a part (`engine/ivf/rounds.rs`). One within a radius is not.
impl EngineRounds for IvfEngine {
    fn round_part(
        &self,
        query: &[f32],
        ask: &Ask,
        filter: Option<&mut dyn FnMut(u64) -> bool>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<Rounded>> {
        if ask.radius.is_some() {
            return Ok(None);
        }
        let s = Search { ef: None, probes: Some(self.probed(ask)?), filter, exact: None };
        self.ivf.round_part(query, ask.wanted, s, part)
    }
    fn widened(&self, query: &[f32], ask: &Ask, tallies: &[Tally]) -> Result<Option<Widened>> {
        if ask.radius.is_some() {
            return Ok(None);
        }
        self.ivf.widened(query, (ask.wanted, Some(self.probed(ask)?)), tallies).map(Some)
    }
}

/// What a search of `ask` finds, every row within its radius or its rows
/// wanted nearest.
fn wanted(ask: &Ask) -> Wanted {
    ask.radius.map_or(Wanted::Nearest(ask.wanted), |radius| Wanted::Within(single(radius), ask.reach()))
}

impl Engine for IvfEngine {
    const METHOD: &'static str = IVF_METHOD;
    const LIST_OPTION: &'static str = options::PROBES;
    fn meta(&self) -> PageId {
        self.ivf.meta()
    }
    fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        self.ivf.insert(vector, row)
    }
    fn insert_run(&self, run: &[(Vec<f32>, u64)]) -> Result<()> {
        self.ivf.insert_run(run)
    }
    fn remove(&self, vector: &[f32], row: u64) -> Result<()> {
        self.ivf.remove(vector, row)
    }
    fn rows(&self, vector: &[f32]) -> Result<Vec<u64>> {
        self.ivf.rows(vector)
    }
    fn holds(&self, vector: &[f32], row: u64) -> Result<bool> {
        self.ivf.holds(vector, row)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        self.ivf.load(entries, spread)
    }
    // Beside writers it inserts each entry as a writer does, into its one
    // untrained list, so the fill's workers insert at once, each placing
    // its entry with no lock held (RULES.md D1565). A whole load trains
    // first, so it takes every entry before it writes any.
    fn concurrent(&self, kind: LoadKind) -> bool {
        match kind {
            LoadKind::BesideWriters => true,
            LoadKind::Whole => false,
        }
    }
    // A whole load's distances are measured on the fill's workers (RULES.md
    // D1569).
    fn spreads(&self, kind: LoadKind) -> bool {
        match kind {
            LoadKind::Whole => true,
            LoadKind::BesideWriters => false,
        }
    }
    // Its centroids and codec trained as a build ends, on the fill's
    // workers, once it holds enough entries (RULES.md D1565, D1580).
    fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        self.ivf.train_built(spread)
    }
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
        self.ivf.entries()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(&self) -> Result<crate::index::Contents> {
        let (held, broken) = self.ivf.held()?;
        Ok(crate::index::contents::of_vectors(held, broken))
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn kept_vector(&self, vector: &[f32]) -> Result<Option<Vec<f32>>> {
        self.ivf.kept_vector(vector).map(Some)
    }
    fn search(&self, query: &[f32], ask: &Ask, filter: Option<&mut dyn FnMut(u64) -> bool>) -> Result<Vec<(f32, u64)>> {
        let s = Search { ef: None, probes: Some(self.probed(ask)?), filter, exact: None };
        match ask.radius {
            Some(radius) => self.ivf.range(query, (single(radius), ask.reach()), s),
            None => self.ivf.nearest(query, ask.wanted, s),
        }
    }
    // The lists it probes, cut among parts (RULES.md D1580).
    fn part_cuts(&self, query: &[f32], ask: &Ask, most: usize) -> Option<Vec<Vec<u8>>> {
        self.ivf.part_cuts(query, (wanted(ask), Some(self.probed(ask).ok()?)), most).ok().flatten()
    }
    // Of a search within a radius; one of the k nearest is in rounds.
    fn part(
        &self,
        query: &[f32],
        ask: &Ask,
        filter: Option<&mut dyn FnMut(u64) -> bool>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<Vec<(f32, u64)>>> {
        let Some(radius) = ask.radius else { return Ok(None) };
        let s = Search { ef: None, probes: Some(self.probed(ask)?), filter, exact: None };
        self.ivf.part(query, single(radius), s, part)
    }
    fn rounds(&self) -> Option<&dyn EngineRounds> {
        Some(self)
    }
    // The lists probed and their live entries, about as many in each, of a
    // search of the k nearest of a trained index (RULES.md D1580, D1518).
    fn round(&self, ask: &Ask) -> Option<Round> {
        let (lists, _) = self.ivf.shape().ok()?;
        if ask.radius.is_some() || lists < 2 {
            return None;
        }
        let probed = self.probed(ask).ok()?;
        let live = usize::try_from(self.ivf.counts().ok()?.0).ok()?;
        let entries = live.saturating_mul(probed).div_euclid(lists);
        let coded = super::Coded::of(self.ivf.quantizer_name());
        Some(Round { lists: probed, entries, all: lists, live, dims: self.dims, coded })
    }
    fn fingerprint(&self) -> Option<u64> {
        self.ivf.fingerprint().ok()
    }
    fn trained(&self) -> Option<(u64, Vec<u8>)> {
        self.ivf.trained()
    }
    fn logged(&self, generation: u64) {
        self.ivf.logged(generation);
    }
    fn train_as(&self, state: &[u8]) -> Result<()> {
        self.ivf.train_as(state)
    }
    fn follow(&self, following: bool) {
        self.ivf.follow(following);
    }
    fn carried(&self) -> Option<Vec<u8>> {
        self.ivf.carried()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn listed(&self) -> Result<Option<crate::index::Listed>> {
        self.ivf.listed().map(Some)
    }
    fn live(&self) -> Option<u64> {
        self.ivf.counts().ok().map(|(live, _)| live)
    }
    fn maintenance_due(&self) -> bool {
        self.ivf.maintenance_due()
    }
    fn maintain(&self) -> Result<bool> {
        self.ivf.maintain()
    }
    fn flush(&self) -> Result<()> {
        self.ivf.save()
    }
    fn free(&self) -> Result<()> {
        self.ivf.free()
    }
    fn retune(&self, desc: &IndexDesc) {
        let o = options_of(desc, self.dims);
        self.ivf.tune(&o.config);
        self.probes.store(o.config.probes, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;
