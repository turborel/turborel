//! \[DESIGN\] What an instance of a temporary table stores (RULES.md D49).
//! Its rows live in a row store made when a transaction first reads or
//! writes them. It has entries of each index its session's definitions give
//! the table, each made complete or not at all. The older versions its
//! transactions keep are in `db/temporary/undo.rs`. All of them live in the
//! instance's pages (`db/temporary/pages.rs`), which spill to a scratch
//! file.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::Uses;
use super::pages::{Pages, Place};
use super::undo::PagedLog;
use crate::catalog::{IndexDesc, TableDesc};
use crate::db::api;
use crate::engine::rows::{RowStore, TableFiles, TableOptions, UndoStore};
use crate::error::{Code, Result, SqlError};
use crate::graph::adjacency::{Adjacency, Direction, Step};
use crate::index::{
    self, ADJACENCY_METHOD, AdjacencyMethod, BTreeMethod, FULLTEXT_METHOD, FullTextMethod, HASH_METHOD, HashMethod, Index, IndexMethod,
    JSON_METHOD, JsonMethod, Key, KeyOrder, KeyProjection, LABELS_METHOD, LabelsMethod, Probe, REACHABILITY_METHOD, RTREE_METHOD,
    RTreeMethod, ReachabilityMethod,
};
use crate::index::{DISKANN_METHOD, DiskAnnMethod, HNSW_METHOD, HnswMethod, IVF_METHOD, IvfMethod};
use crate::log::Lsn;
use crate::spill::{Area, WorkAreas};
use crate::stats::Statistics;
use crate::storage::{Condition, Conjunction, Newest, Region, Row, RowId, Rows, StorageEngine, TableStorage};
use crate::sync::lock_builtin;
use crate::txn::{Concurrency, Persistence, ReadMode, Timestamp, TxCapabilities, TxId, Undo};

/// The capabilities of an instance. They are the row store's, but an
/// instance is never recovered, so its changes are not logged.
const SCRATCH: TxCapabilities =
    TxCapabilities { undo: Undo::Native, concurrency: Concurrency::Engine { serializable: true }, persistence: Persistence::None };

/// \[DESIGN\] An instance's rows. There are none until a transaction first
/// reads or writes them (`TableStorage::begin`). Then they are a table of a
/// row store in its pages. It notes the transactions that began on them and
/// have not ended, those that wrote them, and when the last that wrote them
/// committed. Its entries of each index, by name, are in its pages too.
pub(super) struct Rows_ {
    pub(super) desc: TableDesc,
    /// Which transaction may write it (`Uses::may_write`).
    uses: Arc<Uses>,
    made: Mutex<Option<Arc<dyn TableStorage>>>,
    pub(super) open: Mutex<Vec<TxId>>,
    /// The transactions of `open` that wrote its rows.
    writers: Mutex<Vec<TxId>>,
    /// When the last transaction that wrote its rows committed; 0 if none
    /// did.
    written_at: AtomicU64,
    indexes: Mutex<HashMap<String, Arc<Entries>>>,
    /// Last, so dropped after the rows and entries made in them.
    pages: Arc<Pages>,
}

impl Rows_ {
    /// None yet of `desc`, its pages made at `place`, written as `uses`
    /// lets.
    pub(super) fn new(desc: &TableDesc, place: &Place, uses: &Arc<Uses>) -> Rows_ {
        Rows_ {
            desc: desc.clone(),
            uses: Arc::clone(uses),
            made: Mutex::default(),
            open: Mutex::default(),
            writers: Mutex::default(),
            written_at: AtomicU64::new(0),
            indexes: Mutex::default(),
            pages: Arc::new(Pages::new(place, &desc.name.to_string())),
        }
    }

    /// Sizes its pages' pool to `bytes`, if it is made after this
    /// (`Pages::resize`).
    pub(super) fn resize_pages(&self, bytes: usize) {
        self.pages.resize(bytes);
    }

    /// The rows, if they are made.
    pub(super) fn made(&self) -> Option<Arc<dyn TableStorage>> {
        lock_builtin(&self.made).clone()
    }

    /// Whether a transaction other than `tx` began on its rows and has not
    /// ended.
    pub(super) fn open_to_other(&self, tx: TxId) -> bool {
        lock_builtin(&self.open).iter().any(|&t| t != tx)
    }

    /// The rows, made if they are not, for transaction `tx`. It is noted as
    /// begun on them (`Uses::may_write`).
    fn make(&self, tx: TxId) -> Result<Arc<dyn TableStorage>> {
        self.uses.may_write(self, tx)?;
        let mut made = lock_builtin(&self.made);
        if let Some(rows) = made.as_ref() {
            return Ok(Arc::clone(rows));
        }
        let (pool, file) = self.pages.file()?;
        // Older versions go to the pages too, a batch of them to a page
        // (RULES.md D49).
        let batch = pool.capacity(file)?;
        let undo = UndoStore::fitted(Arc::new(PagedLog::new(Arc::clone(&pool), file)), batch);
        let engine = RowStore::new(TableFiles::over(pool, file, undo), TableOptions::default());
        engine.use_work(Arc::clone(&self.pages.place.work));
        let rows: Arc<dyn TableStorage> = Arc::from(engine.create_table(&self.desc)?);
        *made = Some(Arc::clone(&rows));
        Ok(rows)
    }

    /// Whether a transaction that wrote its rows committed after
    /// `snapshot`, so that a transaction reading at it does not see them.
    pub(super) fn written_after(&self, snapshot: Timestamp) -> bool {
        self.written_at.load(Ordering::Acquire) > snapshot
    }

    /// The rows, made if they are not, for transaction `tx` to write.
    fn write(&self, tx: TxId) -> Result<Arc<dyn TableStorage>> {
        // A writer passed `Uses::may_write` as it began, and no other alters
        // the table while it has the rows open (`Uses::alter`). So a row it
        // writes again takes no lock of the registry.
        if lock_builtin(&self.writers).contains(&tx)
            && let Some(rows) = self.made()
        {
            return Ok(rows);
        }
        let rows = self.make(tx)?;
        let mut writers = lock_builtin(&self.writers);
        if !writers.contains(&tx) {
            writers.push(tx);
        }
        Ok(rows)
    }

    /// Transaction `tx` ended.
    fn ended(&self, tx: TxId) {
        lock_builtin(&self.writers).retain(|&t| t != tx);
        lock_builtin(&self.open).retain(|&t| t != tx);
    }

    /// Empty again, each index's entries too, its pages' file removed.
    pub(super) fn emptied(&self) {
        *lock_builtin(&self.made) = None;
        lock_builtin(&self.indexes).values().for_each(|e| e.emptied());
        self.pages.emptied();
    }

    /// Its entries of each index of `indexes`, by name. Its entries of any
    /// other index are forgotten. It gives the entries it has of the same
    /// columns and method. Else it makes them now, if they can be made
    /// complete. They are empty if it has no rows, or of every version of
    /// its rows if no transaction has them open. Else it gives entries that
    /// refuse every use, so no statement reads or writes through entries
    /// that miss a row (RULES.md D49).
    pub(super) fn entries(&self, indexes: &[IndexDesc]) -> Vec<(String, Arc<Entries>)> {
        let mut kept = lock_builtin(&self.indexes);
        kept.retain(|name, entries| {
            let still = indexes.iter().any(|ix| ix.name == *name);
            if !still {
                entries.discard();
            }
            still
        });
        let mut out = Vec::new();
        for ix in indexes {
            let same = kept.get(&ix.name).filter(|e| same_index(&e.index, ix)).cloned();
            if same.is_none() {
                kept.get(&ix.name).inspect(|e| e.discard());
            }
            let entries = if let Some(entries) = same {
                entries
            } else {
                let made = Arc::new(Entries::new(&self.desc, ix, &self.pages));
                if self.complete(&made).is_ok() {
                    kept.insert(ix.name.clone(), Arc::clone(&made));
                    made
                } else {
                    Arc::new(Entries::refusing(&self.desc, ix))
                }
            };
            out.push((ix.name.clone(), entries));
        }
        out
    }

    /// Adds empty entries of each of `indexes` it has none of. It is a
    /// successor with no row yet (`db/temporary/reshape.rs`).
    pub(super) fn add_empty(&self, indexes: &[IndexDesc]) {
        let mut kept = lock_builtin(&self.indexes);
        for ix in indexes {
            kept.entry(ix.name.clone()).or_insert_with(|| Arc::new(Entries::new(&self.desc, ix, &self.pages)));
        }
    }

    /// Each of its entries.
    pub(super) fn all_entries(&self) -> Vec<Arc<Entries>> {
        lock_builtin(&self.indexes).values().cloned().collect()
    }

    /// Gives `entries`, new, an entry of each version of its rows.
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if a transaction has its rows open, as it may hold
    /// versions not committed; any error of the index as entries are made.
    fn complete(&self, entries: &Entries) -> Result<()> {
        let Some(rows) = self.made() else { return Ok(()) };
        if !lock_builtin(&self.open).is_empty() {
            return Err(SqlError::new(Code::Conflict, "[DESIGN] the rows are open to a transaction".to_owned()));
        }
        entries.add(rows.versions(Timestamp::MAX, Timestamp::MAX, &entries.index.reads()))
    }

    /// Its entries of each index of `indexes`, by name, for transaction
    /// `tx`, of another session or its own, to check its rows against
    /// ALTER TABLE's constraints (`db/temporary/reshape.rs`).
    ///
    /// It gives the entries it has of the same columns and method. Else it
    /// makes them now, and keeps them unless it has others of the name. An
    /// index of `added` is one `tx` adds, which goes if `tx` rolls back. Its
    /// entries are made of the rows `tx` sees if it has begun on them
    /// (`Rows_::fill`). Those of any other index are made as `entries`
    /// makes them. Entries that cannot be made refuse every use.
    ///
    /// # Errors
    ///
    /// Any error of the rows or the index as entries of an index added are
    /// made.
    pub(super) fn entries_for(&self, indexes: &[IndexDesc], (added, tx): (&[String], TxId)) -> Result<Vec<(String, Arc<Entries>)>> {
        let mut kept = lock_builtin(&self.indexes);
        let mut out = Vec::new();
        for ix in indexes {
            let held = kept.get(&ix.name).cloned();
            if let Some(entries) = held.as_ref().filter(|e| same_index(&e.index, ix)) {
                out.push((ix.name.clone(), Arc::clone(entries)));
                continue;
            }
            let made = Arc::new(Entries::new(&self.desc, ix, &self.pages));
            let complete = if added.contains(&ix.name) { self.fill(&made, tx)? } else { self.complete(&made).is_ok() };
            if !complete {
                out.push((ix.name.clone(), Arc::new(Entries::refusing(&self.desc, ix))));
                continue;
            }
            if held.is_none() {
                kept.insert(ix.name.clone(), Arc::clone(&made));
            }
            out.push((ix.name.clone(), made));
        }
        Ok(out)
    }

    /// Gives `entries`, new, of an index transaction `tx` adds, an entry of
    /// each of its rows. If `tx` has begun on them, no other transaction
    /// has (`Uses::alter`), so these are the rows `tx` sees. They are those
    /// every later transaction of its session sees if `tx` commits. Else
    /// the entries are of each version of the rows. It returns whether it
    /// could, which it cannot while another transaction has the rows open.
    ///
    /// # Errors
    ///
    /// Any error of the rows or the index as entries are made.
    fn fill(&self, entries: &Entries, tx: TxId) -> Result<bool> {
        let Some(rows) = self.made() else { return Ok(true) };
        let (other, own) = {
            let open = lock_builtin(&self.open);
            (open.iter().any(|&t| t != tx), open.contains(&tx))
        };
        if other {
            return Ok(false);
        }
        let columns = &entries.index.reads();
        let read = if own { rows.scan(tx, columns) } else { rows.versions(Timestamp::MAX, Timestamp::MAX, columns) };
        entries.add(read)?;
        Ok(true)
    }
}

/// Whether `a` and `b` index the same columns and expressions, by the
/// same method.
fn same_index(a: &IndexDesc, b: &IndexDesc) -> bool {
    a.same_parts(b) && a.method == b.method && a.unique == b.unique
}

/// The rows of an instance whose rows are not made, which are none.
fn no_rows() -> Rows {
    Box::new(std::iter::empty())
}

impl TableStorage for Rows_ {
    fn insert(&self, tx: TxId, row: Row) -> Result<RowId> {
        self.write(tx)?.insert(tx, row)
    }
    fn update(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.write(tx)?.update(tx, id, row)
    }
    fn delete(&self, tx: TxId, id: RowId) -> Result<()> {
        self.write(tx)?.delete(tx, id)
    }
    fn write_newest(&self, tx: TxId, id: RowId, row: Option<&Row>, seen: Timestamp) -> Result<()> {
        self.write(tx)?.write_newest(tx, id, row, seen)
    }
    fn restore(&self, tx: TxId, id: RowId, row: Row) -> Result<()> {
        self.write(tx)?.restore(tx, id, row)
    }
    fn keep_lobs(&self, tx: TxId, replacing: Option<RowId>, row: &mut Row, log: crate::storage::LobLog<'_>) -> Result<()> {
        self.write(tx)?.keep_lobs(tx, replacing, row, log)
    }
    fn get(&self, tx: TxId, id: RowId) -> Result<Option<Row>> {
        self.made().map_or(Ok(None), |rows| rows.get(tx, id))
    }
    fn scan(self: Arc<Self>, tx: TxId, columns: &[usize]) -> Rows {
        self.made().map_or_else(no_rows, |rows| rows.scan(tx, columns))
    }
    fn scan_where(self: Arc<Self>, tx: TxId, columns: &[usize], condition: &Conjunction) -> Rows {
        self.made().map_or_else(no_rows, |rows| rows.scan_where(tx, columns, condition))
    }
    fn row_count(&self) -> usize {
        self.made().map_or(0, |rows| rows.row_count())
    }
    fn read_by_condition(&self, tx: TxId, condition: &Condition) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.read_by_condition(tx, condition))
    }
    fn read_by_region(&self, tx: TxId, region: &Region) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.read_by_region(tx, region))
    }
    fn newest(&self, tx: TxId, id: RowId) -> Result<Newest> {
        self.made().map_or(Ok(Newest::of(None)), |rows| rows.newest(tx, id))
    }
    fn statistics(&self) -> Option<Arc<dyn Statistics>> {
        self.made().and_then(|rows| rows.statistics())
    }
    fn statistics_passes(&self) -> u64 {
        self.made().map_or(0, |rows| rows.statistics_passes())
    }
    fn analyze(&self) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.analyze())
    }
    fn capabilities(&self) -> TxCapabilities {
        SCRATCH
    }
    fn begin(&self, tx: TxId, snapshot: Timestamp) -> Result<()> {
        // A failed begin is never ended by its transaction, so it leaves
        // `open` here.
        self.make(tx)?.begin(tx, snapshot).inspect_err(|_| self.ended(tx))
    }
    fn read_mode(&self, tx: TxId, mode: ReadMode) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.read_mode(tx, mode))
    }
    fn savepoint(&self, tx: TxId) -> u64 {
        self.made().map_or(0, |rows| rows.savepoint(tx))
    }
    fn rollback_to(&self, tx: TxId, savepoint: u64) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.rollback_to(tx, savepoint))
    }
    fn validate(&self, tx: TxId, at: Timestamp) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.validate(tx, at))
    }
    fn commit(&self, tx: TxId, at: Timestamp) {
        if let Some(rows) = self.made() {
            rows.commit(tx, at);
        }
        // Noted before it ends, so `Uses::alter` sees it open or written.
        if lock_builtin(&self.writers).contains(&tx) {
            self.written_at.fetch_max(at, Ordering::AcqRel);
        }
        self.ended(tx);
    }
    fn settle(&self, tx: TxId) {
        if let Some(rows) = self.made() {
            rows.settle(tx);
        }
    }
    fn durable_through(&self) -> Lsn {
        Lsn(u64::MAX)
    }
    fn gc(&self, horizon: Timestamp, removed: crate::storage::Removed<'_>) -> Result<()> {
        self.made().map_or(Ok(()), |rows| rows.gc(horizon, removed))
    }
    fn uncollected(&self) -> bool {
        self.made().is_some_and(|rows| rows.uncollected())
    }
    fn rollback(&self, tx: TxId) -> Result<()> {
        let undone = self.made().map_or(Ok(()), |rows| rows.rollback(tx));
        self.ended(tx);
        undone
    }
}

/// \[DESIGN\] An instance's entries of one of its table's indexes. There
/// are none until first written. Then they are a built-in index of its
/// method in its instance's pages. Entries made by `refusing` could not be
/// made complete, and they refuse every use.
pub(super) struct Entries {
    desc: TableDesc,
    pub(super) index: IndexDesc,
    pages: Option<Arc<Pages>>,
    made: Mutex<Option<Arc<dyn Index>>>,
}

impl Entries {
    /// None yet, of index `index` of `desc`, to be made in `pages`.
    pub(super) fn new(desc: &TableDesc, index: &IndexDesc, pages: &Arc<Pages>) -> Entries {
        Entries { desc: desc.clone(), index: index.clone(), pages: Some(Arc::clone(pages)), made: Mutex::default() }
    }

    /// Entries that refuse every use.
    pub(super) fn refusing(desc: &TableDesc, index: &IndexDesc) -> Entries {
        Entries { desc: desc.clone(), index: index.clone(), pages: None, made: Mutex::default() }
    }

    /// The entries, if they are made.
    fn made(&self) -> Option<Arc<dyn Index>> {
        lock_builtin(&self.made).clone()
    }

    /// Adds an entry of each row `read` gives whose key the index holds
    /// (`IndexDesc::holds`).
    ///
    /// # Errors
    ///
    /// Any error of the read or the index.
    fn add(&self, read: Rows) -> Result<()> {
        for each in read {
            let (id, row) = each?;
            let key = self.index.key_of(&row).ok_or_else(|| api(format!("[DESIGN] a row is shorter than index {}", self.index.name)))?;
            if self.index.holds(&key) {
                self.insert(key, id)?;
            }
        }
        Ok(())
    }

    /// The refusal of a use of refusing entries.
    fn refused(&self) -> SqlError {
        SqlError::new(
            Code::Conflict,
            format!(
                "[DESIGN] index {} of temporary table {} was made while a transaction of this session had its rows open: end the transaction, and run the statement again (RULES.md D49)",
                self.index.name, self.desc.name
            ),
        )
    }

    /// The entries, made in the instance's pages if they are not. They are
    /// of the index's method if it is a built-in one, else of a B-link tree.
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if they refuse every use; any error of the pages or
    /// the method as they are made.
    fn make(&self) -> Result<Arc<dyn Index>> {
        let Some(pages) = &self.pages else { return Err(self.refused()) };
        let mut made = lock_builtin(&self.made);
        if let Some(entries) = made.as_ref() {
            return Ok(Arc::clone(entries));
        }
        let types = self.index.key_types(&self.desc).ok_or_else(|| api(format!("[DESIGN] index {} names no column", self.index.name)))?;
        let on = (&self.desc, &self.index);
        let (pool, file) = pages.file()?;
        let entries: Arc<dyn Index> = if self.index.method == HASH_METHOD {
            Arc::from(HashMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == RTREE_METHOD {
            Arc::from(RTreeMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == DISKANN_METHOD {
            Arc::from(DiskAnnMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == HNSW_METHOD {
            Arc::from(HnswMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == IVF_METHOD {
            Arc::from(IvfMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == FULLTEXT_METHOD {
            // Its documents' places are sorted in the database's work areas
            // (RULES.md D38, D86).
            let method =
                FullTextMethod::with_work(pool, file, Arc::clone(&pages.place.work)).with_rankings(Arc::clone(&pages.place.rankings));
            Arc::from(method.create_on(&types, on)?)
        } else if self.index.method == JSON_METHOD {
            Arc::from(JsonMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == ADJACENCY_METHOD {
            // It is given no budget, so it is read of its tree alone, in
            // the instance's pages (RULES.md D49).
            Arc::from(AdjacencyMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == LABELS_METHOD {
            Arc::from(LabelsMethod::new(pool, file).create_on(&types, on)?)
        } else if self.index.method == REACHABILITY_METHOD {
            Arc::from(ReachabilityMethod::new(pool, file).create_on(&types, on)?)
        } else {
            Arc::from(BTreeMethod::new(pool, file).create_on(&types, on)?)
        };
        *made = Some(Arc::clone(&entries));
        Ok(entries)
    }

    /// The entries, if made. Refusing entries give their refusal.
    fn read(&self) -> Result<Option<Arc<dyn Index>>> {
        match &self.pages {
            Some(_) => Ok(self.made()),
            None => Err(self.refused()),
        }
    }

    /// Empty again.
    fn emptied(&self) {
        *lock_builtin(&self.made) = None;
    }

    /// Forgets them, as their index is dropped or replaced. Their pages are
    /// freed in the instance's file once no statement reads them.
    fn discard(&self) {
        if let Some(entries) = lock_builtin(&self.made).take() {
            entries.discard();
        }
    }
}

/// \[EXTENSION\] The adjacency of the session's own rows. There is none
/// until its entries are made, as there are no rows to follow.
impl Adjacency for Entries {
    fn steps(&self, vertex: &Key, direction: Direction, out: &mut Vec<Step>) -> Result<()> {
        let made = self.read()?.and_then(Index::adjacency);
        made.map_or(Ok(()), |a| a.steps(vertex, direction, out))
    }
    fn degree(&self, vertex: &Key, direction: Direction) -> Result<u64> {
        let made = self.read()?.and_then(Index::adjacency);
        made.map_or(Ok(0), |a| a.degree(vertex, direction))
    }
    fn edges(&self) -> u64 {
        self.made().and_then(Index::adjacency).map_or(0, |a| a.edges())
    }
}

impl Index for Entries {
    fn adjacency(self: Arc<Self>) -> Option<Arc<dyn Adjacency>> {
        (self.index.method == ADJACENCY_METHOD).then_some(self)
    }
    /// Those of the entries made, if they are. Else there are none, and the
    /// table is read.
    fn members(self: Arc<Self>) -> Option<Arc<dyn crate::graph::indexes::Members>> {
        self.made().and_then(Index::members)
    }
    /// Those of the entries made, if they are. Else there are none, and no
    /// search is pruned.
    fn reachability(self: Arc<Self>) -> Option<Arc<dyn crate::graph::indexes::Reachability>> {
        self.made().and_then(Index::reachability)
    }
    fn nearest(
        self: Arc<Self>,
        query: &index::NearestQuery,
        budget: &Arc<crate::memory::MemoryBudget>,
    ) -> Result<Option<index::NeighbourEntries>> {
        self.read()?.map_or(Ok(None), |entries| entries.nearest(query, budget))
    }
    fn approximate(
        self: Arc<Self>,
        query: &index::NearestQuery,
        budget: &Arc<crate::memory::MemoryBudget>,
        filter: Option<&mut dyn index::RowFilter>,
    ) -> Result<Option<index::NeighbourEntries>> {
        self.read()?.map_or(Ok(None), |entries| entries.approximate(query, budget, filter))
    }
    fn key_projection(&self) -> Option<Arc<dyn KeyProjection>> {
        if index::vector::is_vector_method(&self.index.method) {
            return Some(index::vector::projection());
        }
        if self.index.method == FULLTEXT_METHOD {
            // The projection of the index made of this descriptor (RULES.md
            // D86). A descriptor it refuses makes no index either.
            return FullTextMethod::projection(&self.index).ok();
        }
        if self.index.method == JSON_METHOD {
            return Some(JsonMethod::projection());
        }
        if self.index.method != RTREE_METHOD {
            return None;
        }
        RTreeMethod::projection(&self.index.key_types(&self.desc)?)
    }
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        self.make()?.insert(key, row)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, work: (&WorkAreas, Area)) -> Result<()> {
        self.make()?.load(entries, work)
    }
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        self.read()?.map_or(Ok(()), |entries| entries.remove(key, row))
    }
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        self.read()?.map_or(Ok(Vec::new()), |entries| entries.rows(key))
    }
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        self.made().map_or(Some(0), |entries| entries.estimate(probe))
    }
    fn read_region(&self, probe: &Probe) -> Option<Vec<crate::spatial::Bounds>> {
        self.made().and_then(|entries| entries.read_region(probe))
    }
    fn distinct_keys(&self) -> Option<f64> {
        self.made().and_then(|entries| entries.distinct_keys())
    }
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> index::Entries {
        match self.read() {
            Ok(Some(entries)) => entries.search(probe, order),
            Ok(None) => Box::new(std::iter::empty()),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    }
}
