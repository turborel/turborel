//! \[EXTENSION\] The DiskANN index method, "diskann". It is an approximate
//! nearest-neighbour index of one fixed-dimension vector column, over the
//! engine in `engine/diskann.rs` [DiskANN, NeurIPS 2019], the vector
//! vector_standard's DISK NEIGHBOR GRAPH (§10.1, §10.2). Its options are
//! in `options.rs`. What it shares with the other vector methods is in
//! `vector.rs`.
//!
//! Its graph's nodes are in the pages of the method's file, its codes and
//! hot nodes in memory reserved of the database's budget (RULES.md D38).
//! A checkpoint writes each index's meta page, then syncs the file, so a
//! reopened index is as the checkpoint left it, and recovery mends it as
//! any index (D25). A bulk build (`Index::load`) runs Vamana's two passes
//! [§2.3], or the merged build past its memory [§3.1]. An index filled
//! row by row, as CREATE INDEX does while writers go on, grows by
//! FreshDiskANN's inserts. Maintenance then trains its codes and makes its
//! hot-node cache again.

pub mod options;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use self::options::{Options, options_of};
use super::vector::{
    Ask, Column, Deferred, Engine, Held, Measured, Place, VectorIndex, approximate_support, column_of, default_desc, disk_metric,
    disk_quantizer, located, plain, serves,
};
use super::{Index, IndexMethod, LoadKind, NearestQuery, NearestSupport, Walk};
use crate::catalog::{IndexDesc, TableDesc};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::MemoryPages;
use crate::engine::diskann::{DiskAnn, Layout, MOST_ROUNDS, Plugins, Search};
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::memory::Host;
use crate::storage::TableOption;
use crate::value::{CompOp, DataType};
use crate::vector::metric::Metrics;
use crate::vector::quantizer::Quantizers;

/// The name of `DiskAnnMethod`.
pub const DISKANN_METHOD: &str = "diskann";
/// \[DESIGN\] Dimensions a byte of the built-in PQ's code stands for when
/// PQ_BYTES is 0, two. The PQ's own default of four leaves a 64-dimension
/// vector 16 bytes. That is too coarse to guide a search to the true
/// nearest of a cluster, whose distances differ little. At two the codes
/// are still an eighth of FLOAT32 vectors [DiskANN, NeurIPS 2019 §3.1, the
/// compression a choice of memory].
const DIMS_PER_CODE_BYTE: u32 = 2;

/// \[EXTENSION\] The DiskANN index method, in one pager file.
pub struct DiskAnnMethod {
    place: Place<Deferred<DiskEngine>>,
}

impl DiskAnnMethod {
    /// Stores its indexes in the registered file of this buffer pool.
    pub fn new(pool: Arc<BufferPool>, file: FileId) -> DiskAnnMethod {
        DiskAnnMethod { place: Place::new(pool, file) }
    }

    /// Creates its budgeted memory file lazily, when the first index is
    /// made. A database attaches its memory budget before using it. Its
    /// pool is a database's default pool, not the 2 MiB of other methods
    /// in memory. A node is read from its page at every hop, and a pool
    /// smaller than the graph misses on most hops, each miss a checksum of
    /// the page.
    pub fn in_memory() -> DiskAnnMethod {
        DiskAnnMethod { place: Place::sharing(MemoryPages::new(crate::db::POOL_BYTES)) }
    }

    pub(crate) fn sharing(memory: Arc<MemoryPages>) -> DiskAnnMethod {
        DiskAnnMethod { place: Place::sharing(memory) }
    }

    /// Ordering by the metrics `metrics` gives, the database's.
    #[must_use]
    pub fn with_metrics(self, metrics: Metrics) -> DiskAnnMethod {
        DiskAnnMethod { place: self.place.with_metrics(metrics) }
    }

    /// Compressing by the quantizers `quantizers` gives, the database's.
    #[must_use]
    pub fn with_quantizers(self, quantizers: Quantizers) -> DiskAnnMethod {
        DiskAnnMethod { place: self.place.with_quantizers(quantizers) }
    }

    /// The plug-ins of an index of `column` with options `o`, and the
    /// names of the metric it orders by and of the one it measures by.
    fn plugins(&self, o: &Options, column: Column) -> Result<(Plugins, Measured)> {
        let m = self.place.metric((&o.metric, true, o.shared.normalized), column)?;
        let quantizer = self.place.quantizer(&o.quantizer)?.map(|q| disk_quantizer(q, Arc::clone(&m.metric), code_bytes(o, column)));
        let plugins = Plugins { metric: disk_metric(&m.metric, column), quantizer };
        Ok((plugins, m))
    }

    /// An index of `columns` as `desc` describes, made anew or, of a
    /// locator, opened.
    fn index(&self, columns: &[DataType], desc: &IndexDesc, locator: Option<&[u8]>) -> Result<Box<dyn Index>> {
        let column = column_of(DISKANN_METHOD, columns)?;
        plain(DISKANN_METHOD, desc)?;
        let o = options_of(desc)?;
        let (plugins, metric) = self.plugins(&o, column)?;
        let (pool, file) = self.place.files()?;
        let budget = self.place.budget();
        // [DESIGN] RULES.md D1495. One opened is read on first use.
        let engine = if let Some(locator) = locator {
            let (meta, rerank, tuning) = (located(locator, column)?, o.rerank, o.tuning);
            Deferred::later(
                meta,
                Box::new(move || {
                    let ann = DiskAnn::open(Arc::clone(&pool), file, meta, (tuning, plugins.clone()), Arc::clone(&budget))?;
                    DiskEngine::of(ann, column, rerank)
                }),
            )
        } else {
            let layout = Layout { dims: column.dims, degree: o.degree, element: o.element };
            Deferred::now(DiskEngine::of(DiskAnn::create(pool, file, layout, (o.tuning, plugins), budget)?, column, o.rerank)?)
        };
        let held = Held::new(engine);
        self.place.keep(&held);
        Ok(Box::new(VectorIndex::new(held, column, metric, o.shared)))
    }
}

impl IndexMethod for DiskAnnMethod {
    /// Of a temporary table's instance too, in its pages (`index/temporary.rs`).
    fn temporary_indexes(&self) -> Option<&dyn crate::index::TemporaryIndexes> {
        Some(self)
    }
    fn supports_nearest(&self, query: &NearestQuery, columns: &[DataType]) -> NearestSupport {
        approximate_support(DISKANN_METHOD, query, columns)
    }
    fn serves_metric(&self, index: &IndexDesc, call: &str) -> bool {
        let normalized = options_of(index).is_ok_and(|o| o.shared.normalized);
        self.metric(index).is_some_and(|m| serves(&m, normalized, call))
    }
    fn metric(&self, index: &IndexDesc) -> Option<String> {
        self.place.metric_name(&options_of(index).ok()?.metric)
    }
    fn name(&self) -> &'static str {
        DISKANN_METHOD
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
        self.index(columns, &default_desc(DISKANN_METHOD), None)
    }
    fn open(&self, columns: &[DataType], locator: &[u8]) -> Result<Option<Box<dyn Index>>> {
        self.index(columns, &default_desc(DISKANN_METHOD), Some(locator)).map(Some)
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

/// The bytes of a code of an index of `column` with options `o`. They are
/// PQ_BYTES if set. If it is 0 and the quantizer is the built-in PQ, they
/// are a byte for each `DIMS_PER_CODE_BYTE` dimensions. Otherwise they are
/// 0, the quantizer's default.
fn code_bytes(o: &Options, column: Column) -> usize {
    if o.shared.code_bytes != 0 || o.quantizer != options::PQ {
        return o.shared.code_bytes;
    }
    usize::try_from(column.dims.checked_div(DIMS_PER_CODE_BYTE).unwrap_or(1).max(1)).unwrap_or(1)
}

/// A DiskANN graph as a vector index's engine, and its RERANK.
pub(crate) struct DiskEngine {
    ann: DiskAnn,
    rerank: AtomicBool,
}

impl DiskEngine {
    /// The engine of `ann`, an index of `column`, reranking as `rerank`.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if its dimensions are not its column's.
    fn of(ann: DiskAnn, column: Column, rerank: bool) -> Result<DiskEngine> {
        if ann.layout().dims != column.dims {
            return Err(SqlError::new(Code::Corrupt, "[DESIGN] a DiskANN index's dimensions differ from its column's"));
        }
        Ok(DiskEngine { ann, rerank: AtomicBool::new(rerank) })
    }

    /// The rows `filter` admits of a search widened until it finds
    /// `ask.wanted` of them, its list doubled each time, as the engine's
    /// own filter does. Each row is asked of once. The engine's filter must
    /// be `Sync`, which a filter reading the table is not, so it is asked
    /// here, after each search, with no lock held.
    // R-SAFE-3: the filter comes through `Engine::search` as dyn, so kept dyn.
    fn filtered(&self, query: &[f32], (ask, list): (&Ask, usize), filter: &mut dyn FnMut(u64) -> bool) -> Result<Vec<(f32, u64)>> {
        let mut asked: HashMap<u64, bool> = HashMap::new();
        let mut list = list;
        let mut kept = Vec::new();
        for _ in 0..MOST_ROUNDS {
            let wide = u32::try_from(list).unwrap_or(u32::MAX);
            let s = Search { results: list, list: Some(wide), width: ask.beam_width, radius: ask.radius, ..Search::default() };
            let (found, _) = self.ann.search(query, &s)?;
            let complete = found.len() < list;
            kept.clear();
            for c in found {
                if ask.radius.is_none() && kept.len() >= ask.wanted {
                    break;
                }
                let admitted = if let Some(admitted) = asked.get(&c.row) {
                    *admitted
                } else {
                    let admitted = filter(c.row);
                    asked.insert(c.row, admitted);
                    admitted
                };
                if admitted {
                    kept.push((c.distance, c.row));
                }
            }
            if complete || kept.len() >= ask.wanted || ask.radius.is_some() {
                break;
            }
            list = list.saturating_mul(2);
        }
        Ok(kept)
    }
}

impl Engine for DiskEngine {
    const METHOD: &'static str = DISKANN_METHOD;
    const LIST_OPTION: &'static str = options::SEARCH_LIST;
    const LINKED: bool = true;
    fn meta(&self) -> PageId {
        self.ann.meta()
    }
    fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        self.ann.insert(vector, row)
    }
    fn remove(&self, vector: &[f32], row: u64) -> Result<()> {
        self.ann.remove(vector, row)
    }
    fn rows(&self, vector: &[f32]) -> Result<Vec<u64>> {
        self.ann.rows(vector)
    }
    fn holds(&self, vector: &[f32], row: u64) -> Result<bool> {
        self.ann.holds_row(vector, row)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        self.ann.load_on(entries, spread)
    }
    // [DESIGN] (RULES.md D1565) Its inserts search and prune with no
    // latch held and write a node's edges only if they are still as read
    // (`engine/diskann/fresh.rs`), so they run at once beside writers.
    fn concurrent(&self, kind: LoadKind) -> bool {
        kind == LoadKind::BesideWriters
    }
    // [DESIGN] (RULES.md D1569) Its whole load is the paper's Vamana
    // passes over every vector, each pass's points inserted in batches on
    // the fill's workers (`engine/diskann/batched.rs`).
    fn spreads(&self, kind: LoadKind) -> bool {
        kind == LoadKind::Whole
    }
    // Its codebook trained as a build ends, on the fill's workers, once it
    // holds DISKANN.TRAIN_AT nodes (RULES.md D1565, D1584).
    fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        self.ann.train_built(spread)
    }
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
        self.ann.entries()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(&self) -> Result<crate::index::Contents> {
        let (held, broken) = self.ann.held()?;
        Ok(crate::index::contents::of_vectors(held, broken))
    }
    // A node keeps its whole vector, its code apart (`codes_apart`).
    #[cfg(any(test, feature = "test-hooks"))]
    fn kept_vector(&self, vector: &[f32]) -> Result<Option<Vec<f32>>> {
        Ok(Some(vector.to_vec()))
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn codes_apart(&self) -> Result<Vec<String>> {
        self.ann.codes_apart()
    }
    // R-SAFE-3: a closure kept in a value, as HNSW and IVF keep it in their
    // `Search`, so the trait's filter is kept dyn.
    fn search(&self, query: &[f32], ask: &Ask, filter: Option<&mut dyn FnMut(u64) -> bool>) -> Result<Vec<(f32, u64)>> {
        let own = usize::try_from(self.ann.tuning()?.search_list).unwrap_or(1);
        let list = ask.list(own);
        if let Some(filter) = filter {
            return self.filtered(query, (ask, list), filter);
        }
        // RERANK ON gives the executor the whole list to order again by
        // the SQL distance. OFF gives the rows asked alone, in the index's
        // order.
        let results = if self.rerank.load(Ordering::Relaxed) { list.max(ask.wanted) } else { ask.wanted };
        let s = Search {
            results,
            list: Some(u32::try_from(list).unwrap_or(u32::MAX)),
            width: ask.beam_width,
            selectivity: ask.selectivity,
            radius: ask.radius,
            filter: None,
        };
        let (found, _) = self.ann.search(query, &s)?;
        Ok(found.into_iter().map(|c| (c.distance, c.row)).collect())
    }
    fn live(&self) -> Option<u64> {
        Some(self.ann.counts().live)
    }
    fn maintenance_due(&self) -> bool {
        self.ann.maintenance_due()
    }
    fn maintain(&self) -> Result<bool> {
        self.ann.maintain()
    }
    fn flush(&self) -> Result<()> {
        self.ann.flush()
    }
    fn free(&self) -> Result<()> {
        self.ann.free()
    }
    fn retune(&self, desc: &IndexDesc) {
        if let Ok(o) = options_of(desc) {
            self.rerank.store(o.rerank, Ordering::Relaxed);
            // Reconfiguring cannot report; a refused retune leaves the
            // old tuning, which still searches correctly.
            let _ = self.ann.retune(o.tuning);
        }
    }
    // Its graph's, alike on every copy, as the log holds its links
    // (RULES.md D1584).
    fn fingerprint(&self) -> Option<u64> {
        self.ann.fingerprint().ok()
    }
    // The sequence of its graph's last change logged or applied (D1584).
    fn structure_seq(&self) -> Option<u64> {
        Some(self.ann.structure_seq())
    }
    // [DESIGN] (RULES.md D1584) A beam walk has no part a member walks
    // alone, so each part walks it whole and keeps its share.
    const WALKS: bool = true;
    // Its list expanded, and the list whole if it re-ranks, else the rows
    // wanted, as `search` gives them; of a radius, the list.
    fn walk(&self, ask: &Ask) -> Option<Walk> {
        let list = ask.list(usize::try_from(self.ann.tuning().ok()?.search_list).unwrap_or(1));
        let given = match (ask.radius, self.rerank.load(Ordering::Relaxed)) {
            (Some(_), _) | (None, true) => list.max(ask.wanted),
            (None, false) => ask.wanted,
        };
        Some(Walk { expanded: list, given })
    }
    // The log holds its graph change by change (RULES.md D1584).
    fn logs_structure(&self) -> bool {
        true
    }
    fn follow(&self, following: bool) {
        self.ann.follow(following);
    }
    fn link_to(&self, sink: Option<Arc<dyn crate::engine::linked::LinkSink>>, whole: bool) -> Result<()> {
        self.ann.link_to(sink, whole)
    }
    fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<crate::engine::linked::Applied> {
        self.ann.apply_linked(first, deltas)
    }
    fn whole_run(&self) -> Option<bool> {
        self.ann.whole_run()
    }
    fn begin_run(&self) {
        self.ann.begin_run();
    }
    fn await_whole(&self) {
        self.ann.await_whole();
    }
    fn awaits_whole(&self) -> bool {
        self.ann.awaits_whole()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Decimal, Value};
    use crate::vector::Element;

    /// The options of a DiskANN index setting `set`.
    fn options_setting(set: &[(&str, Value)]) -> Options {
        let mut desc = default_desc(DISKANN_METHOD);
        desc.options = set.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect();
        options_of(&desc).unwrap()
    }

    /// Verifies: [EXTENSION] [DiskANN, NeurIPS 2019 §3.1] With PQ_BYTES 0
    /// the built-in PQ's codes of a 64-dimension column are 32 bytes, half
    /// the dimensions, not the PQ's own default of 16, too coarse to guide
    /// a search on dense clusters. PQ_BYTES set is taken as set. Another
    /// quantizer keeps its own default (0). The option's help says so.
    #[test]
    fn diskann_codes_default_to_half_the_dimensions() {
        let column = Column { dims: 64, element: Element::Float32 };
        assert_eq!(code_bytes(&options_setting(&[]), column), 32);
        let eight = Value::Exact(Decimal::new(8, 0));
        assert_eq!(code_bytes(&options_setting(&[(options::PQ_BYTES, eight)]), column), 8);
        let other = Value::Char("BQ".into());
        assert_eq!(code_bytes(&options_setting(&[(options::QUANTIZER, other)]), column), 0);
        assert_eq!(code_bytes(&options_setting(&[]), Column { dims: 1, element: Element::Float32 }), 1);
        let declared = options::options();
        let doc = declared.iter().find(|o| o.name == options::PQ_BYTES).map(|o| o.doc.as_str());
        assert!(doc.is_some_and(|d| d.contains("half the dimensions")), "{doc:?}");
    }

    /// Verifies: [DESIGN] A DiskANN method in memory pools its pages in a
    /// database's default pool, not the 2 MiB of the other methods in
    /// memory. Its searches read a node's page at every hop, and a pool
    /// smaller than the graph would miss on most of them, each miss a
    /// checksum of the page.
    #[test]
    fn diskann_in_memory_pools_as_a_database() {
        let (pool, _) = DiskAnnMethod::in_memory().place.files().unwrap();
        let page = usize::try_from(crate::disk::pager::DEFAULT_PAGE_SIZE).unwrap();
        assert_eq!(pool.frames(), crate::db::POOL_BYTES.checked_div(page).unwrap());
    }
}
