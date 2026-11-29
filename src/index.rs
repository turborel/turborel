//! \[EXTENSION\] Indexes do not exist in X3.135-1986, which has no CREATE INDEX.
//! \[DESIGN\] Index access methods. An `IndexMethod` declares which comparisons and calls it finds rows by, and whether in key
//! order. The planner asks each for an estimate and picks the cheapest supported path. Built in are "btree", a B-link tree for
//! equality and ranges, "hash", a linear hash table for equality, and "rtree", an R-link tree for coordinate bounds. "fulltext"
//! is an inverted index of words (RULES.md D86), and "json" one of JSON documents' paths and values. "xml_path", "xml_value",
//! "xml_property" and "xml_primary" (`index/xml.rs`) are B-link trees of the paths and values of an XML column's nodes, for
//! XQuery's paths (RULES.md D106). "diskann", "hnsw", "ivf", "inverted" and "hybrid" serve distance searches (RULES.md D95).
//! "adjacency" holds a graph's edges by endpoint, "labels" numbers an element table's rows for label tests, and
//! "reachability" knows which vertices edges lead to. A key may be of expressions of its table's columns (`index/expression.rs`).

pub mod adjacency;
mod blink;
pub mod diskann;
mod key;
mod names;
pub use key::Key;
pub use names::{BTREE_METHOD, HASH_METHOD, RTREE_METHOD};
mod counted;
mod entries;
#[cfg(test)]
pub(crate) use entries::searched;
pub use entries::{Encoded, EncodedEntries, EncodedEntry, Entries, KeyProbe, RowIds};
pub mod expression;
pub mod fulltext;
mod hash;
pub mod hnsw;
pub mod ivf;
pub mod json;
pub mod labels;
mod nearest;
mod probe;
mod projection;
pub mod reachability;
mod rtree;
mod sparse;
mod stats;
mod uses;
pub(crate) mod vector;
pub mod xml;

use std::sync::Arc;

pub use adjacency::{ADJACENCY_METHOD, AdjacencyMethod};
pub use blink::BTreeMethod;
pub use diskann::{DISKANN_METHOD, DiskAnnMethod};
pub use fulltext::{FULLTEXT_METHOD, FullTextMethod};
pub use hash::HashMethod;
pub use hnsw::{HNSW_METHOD, HnswMethod};
pub use ivf::{IVF_METHOD, IvfMethod};
pub use json::{JSON_METHOD, JsonMethod};
pub use labels::{LABELS_METHOD, LabelsMethod};
pub use nearest::{Approximation, FilterHint, NearestQuery, NearestSupport, NeighbourEntries, RowFilter, same_metric};
pub use probe::{ColumnComparison, KeyOrder, Predicate, Probe};
pub use projection::KeyProjection;
pub use reachability::{REACHABILITY_METHOD, ReachabilityMethod};
pub use rtree::{Envelopes, KeyPairs, RTreeMethod};
pub use sparse::{BLOCK_SIZE_OPTION, QUANTIZATION_OPTION, SPARSE_METHOD, SparseIndex, SparseMethod, VECTOR_TYPE};
pub use uses::{IndexSizes, Used, Uses, Using, part_of, used};
pub use xml::{XML_PATH_METHOD, XML_PRIMARY_METHOD, XML_PROPERTY_METHOD, XML_VALUE_METHOD, XmlMethod};

use crate::catalog::{IndexDesc, TableDesc};
use crate::error::Result;
use crate::memory::Host;
use crate::spill::{Area, WorkAreas};
use crate::storage::{RowId, TableOption};
use crate::value::{CompOp, DataType};

/// \[DESIGN\] The most entries a built-in method's estimate counts. It is
/// fixed, not a setting (RULES.md D36), as it is what a method spends on its
/// own estimate. Past it an estimate is not cheap.
pub(crate) const MOST_COUNTED: usize = 1_000;
/// `MOST_COUNTED` as a count of rows, which the planner's estimates take.
pub(crate) const MOST_COUNTED_ROWS: f64 = 1_000.0;

/// \[EXTENSION\] A kind of index. It creates `Index`es and says which probes they answer.
///
/// Contract (RULES.md R-SAFE-3; checked for btree and hash by
/// `test/integration/index_contracts.rs`):
/// * `name` is unique among the registered methods, and constant.
/// * `supports_compare(op, types)` is true only if every index it creates
///   on those types answers `Probe::Compare` with `op` exactly, and
///   `supports_prefix(columns, equal, then)` only if every index it creates
///   on `columns` columns answers exactly a `Probe::Prefix` of `equal`
///   values and a comparison by `then`.
/// * `supports_predicate` is true only if every index it creates on the
///   given types returns every match of the registered function, indexed
///   column and argument position. Extra candidates are allowed
///   (RULES.md D34). Support covers every accepted other argument,
///   including null, so prepared executions may replace that value.
/// * `ordered()` is true only if `search` gives its entries in the key
///   order asked (`KeyOrder`), by the [X3.135-1986 §5.11] comparison rules.
/// * `create` returns an empty index on columns of the types given.
/// * `open` returns the index whose `locator` it gave, holding the entries
///   it held at the last `checkpoint`, or `None` if it keeps nothing between
///   runs; the database then makes it anew from its table.
/// * `attach` is called once, as the method is registered, before any other
///   method but `name`; the memory its caches hold it reserves of the
///   `Host`'s budget, giving it back as they are dropped (RULES.md D38).
/// * Methods may be called from several threads at once (`Send + Sync`). An
///   implementation guards its own state.
/// * No method may call back into the `Database` or its sessions (RULES.md
///   R-ERR-4). The `Database` docs say what happens if one does.
pub trait IndexMethod: Send + Sync {
    /// Whether indexes on these types offer distance candidates for this
    /// call's declared semantics, certified ([`NeighbourEntries`]) or
    /// approximate ([`Approximation`]). Only a query asking for an
    /// approximate search reads approximate ones, of the index's own metric
    /// (the query's `metric`, [`same_metric`]). Requests may still decline.
    /// By default, unsupported.
    fn supports_nearest(&self, _query: &NearestQuery, _columns: &[DataType]) -> NearestSupport {
        NearestSupport::No
    }
    /// \[EXTENSION\] The metric the index `index` describes orders by, of
    /// an approximate method, read only for a call of it (R13.1). None
    /// by default.
    fn metric(&self, _index: &IndexDesc) -> Option<String> {
        None
    }
    /// \[EXTENSION\] Whether the index `index` describes serves a call of
    /// metric `call`, upper case (R13.1). By default, of its own metric
    /// (`metric`, [`same_metric`]); a vector index of a column declared
    /// normalized serves COSINE of a DOT index too.
    fn serves_metric(&self, index: &IndexDesc, call: &str) -> bool {
        self.metric(index).is_some_and(|m| same_metric(&m, call))
    }
    /// The method's name, as `create_index` and `IndexDesc::method` give it.
    fn name(&self) -> &'static str;
    /// Takes what the database registering it provides, its memory budget.
    /// By default, nothing, for a method that holds no cache.
    ///
    /// # Errors
    ///
    /// The method cannot work with it, and it is not registered.
    fn attach(&self, _host: &Host) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Itself as it declares settings and is told them
    /// (`Configurable`, RULES.md D36), if it has any. By default, none.
    fn configurable(&self) -> Option<&dyn crate::settings::Configurable> {
        None
    }
    /// Can a `Probe::Compare` with this operator be answered?
    fn supports(&self, op: CompOp) -> bool;
    /// Whether comparison probes are supported on these column types.
    /// Defaults to `supports`; a method accepting lossy keys may restrict it.
    fn supports_compare(&self, op: CompOp, _columns: &[DataType]) -> bool {
        self.supports(op)
    }
    /// Can an index on `columns` columns answer a `Probe::Prefix` of
    /// `equal` values, then a comparison by `then`, if given? By default, no.
    fn supports_prefix(&self, _columns: usize, _equal: usize, _then: Option<CompOp>) -> bool {
        false
    }
    /// Can an index on `columns` columns answer a `Probe::Range` of `equal`
    /// values, then two bounds of the next column? By default, no.
    fn supports_range(&self, _columns: usize, _equal: usize) -> bool {
        false
    }
    /// \[EXTENSION\] Whether an index on `columns` can find every match
    /// for this function call, for every accepted other argument,
    /// including null. Extra candidates are allowed (RULES.md D34).
    /// Defaults to false. Support must stay fixed for the method's life.
    fn supports_predicate(&self, _predicate: &Predicate, _columns: &[DataType]) -> bool {
        false
    }
    /// Can an index on `columns` columns answer all independent
    /// comparisons, each a key-column position and operator, exactly?
    /// By default, no. Values use the same SQL rules as `Probe::Compare`.
    fn supports_columns(&self, _columns: usize, _comparisons: &[(usize, CompOp)]) -> bool {
        false
    }
    /// Does `search` give its entries in the key order asked (by the
    /// [X3.135-1986 §5.11] comparison rules)? If so, the planner may use it
    /// to satisfy ORDER BY.
    fn ordered(&self) -> bool {
        false
    }
    /// \[DESIGN\] (RULES.md D34) Are the keys `search` gives decoded by
    /// `engine::key::decode_key` from those `encode_key` made of the rows'
    /// values? If so, an index-only scan may give a column's value from
    /// them, of a type the codec restores (`engine::key::restores`).
    /// By default, no.
    fn restores_keys(&self) -> bool {
        false
    }
    /// A new, empty index on columns of `columns`, the types of its key's
    /// values in order.
    ///
    /// # Errors
    ///
    /// The method cannot make the index, as when its storage fails; the
    /// definition that needed it then fails.
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>>;
    /// The index on columns of `columns` this method made before, found by
    /// the `locator` it gave (`Index::locator`), or `None` if it keeps
    /// nothing between runs. By default, `None`.
    ///
    /// # Errors
    ///
    /// The method cannot read the index; the database is not opened.
    fn open(&self, _columns: &[DataType], _locator: &[u8]) -> Result<Option<Box<dyn Index>>> {
        Ok(None)
    }
    /// \[EXTENSION\] The options its indexes take (RULES.md D41), set by
    /// `CREATE INDEX ... WITH (...)` and changed by `ALTER INDEX ... SET`;
    /// `create_on` and `open_on` find an index's in its descriptor
    /// (`IndexDesc::options`). By default, none.
    fn index_options(&self) -> Vec<TableOption> {
        Vec::new()
    }
    /// \[EXTENSION\] `create`, for the index `on` describes, of the table
    /// it describes. It may read the index's options and the table's, the
    /// method's among them (RULES.md D41). By default, `create`.
    ///
    /// # Errors
    ///
    /// As `create`.
    fn create_on(&self, columns: &[DataType], _on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
        self.create(columns)
    }
    /// \[EXTENSION\] `open`, for the index `on` describes, as `create_on`.
    /// By default, `open`.
    ///
    /// # Errors
    ///
    /// As `open`.
    fn open_on(&self, columns: &[DataType], locator: &[u8], _on: (&TableDesc, &IndexDesc)) -> Result<Option<Box<dyn Index>>> {
        self.open(columns, locator)
    }
    /// Makes every index's entries durable, no transaction being open.
    /// By default, nothing, for a method that keeps nothing.
    ///
    /// # Errors
    ///
    /// The method cannot write or sync its files; the database is then not
    /// closed cleanly.
    fn checkpoint(&self) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] That its indexes may key `columns`, of an index `what`
    /// names. By default, as SQL keys values, each column's values compared
    /// [ISO/IEC 9075-2:2023 §9.12 SR3]; an XML method's, one XML column
    /// (RULES.md D106).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 or -900 if they may not be keyed.
    fn check_columns(&self, columns: &[DataType], what: &str) -> Result<()> {
        columns.iter().try_for_each(|t| crate::binder::key_operand(t, what))
    }
}

/// Methods take `&self`, and `search` the index held. An index guards its
/// own state (see `storage.rs`). Changes are recorded in the coordinator's
/// undo log, so an index needs no transaction support of its own. A change
/// that fails has not been made. The statement fails, and an undo that
/// fails marks the table damaged (RULES.md D19).
///
/// \[DESIGN\] An index holds entries, (key, id) pairs, counted. The same pair may be inserted more than once, and each insert is taken
/// back by one remove. A table whose engine keeps versions of its rows (RULES.md D29) has an entry for each run of consecutive versions
/// of a row with one key (RULES.md D443). So two versions apart with the same key give one pair twice. When the last version of a run
/// is removed, its entry is removed, and the pair stays while another run has it. A search may then find an entry of a version a reader
/// does not see. The reader keeps a row only if the version it sees has the entry's key.
///
/// Contract (RULES.md R-SAFE-3; checked by `test/integration/index_contracts.rs`):
/// * Callers insert a key containing a null only into the index of a
///   UNIQUE NULLS NOT DISTINCT constraint (`IndexDesc::nulls`), and probe
///   only with probes the method supports. No comparison probe selects
///   such a key. `Probe::Predicate` may return one as an extra candidate.
/// * Unless `key_projection` declares the D85 projected-key contract,
///   counts and returned keys refer to the original inserted keys.
///   With a projection they refer to projected keys. `rows`/`key_rows`
///   give projection-equality candidates, and readers recheck original
///   row values. Such an index cannot provide SQL key order or covering reads.
/// * For comparison probes and `Probe::All`, `search` gives exactly the
///   (key, id) pairs inserted more often than removed whose key satisfies
///   the probe by the [X3.135-1986 §5.11]
///   comparison rules (`Probe::All` gives every pair), each once, as it is
///   read. It holds no more of them in memory than a page's or a bucket's,
///   so a probe of a whole index costs what is read of it, and the caller
///   looks for a cancel between entries (RULES.md D34, D44). A pair
///   inserted or removed while it reads may or may not be given, and one
///   held throughout is given once. An error of its storage is given as an
///   entry is, and callers read no further.
/// * For `Probe::Predicate`, `search` returns every matching inserted
///   `(Key, RowId)` pair, each once. It may also return extra candidates,
///   each once. Keys contain inserted values unless `key_projection`
///   explicitly declares their projection. The executor fetches visible row versions and
///   checks the full WHERE condition (RULES.md D34). The function's
///   declaration and the method's support must hold for the index's life.
///   Estimates and searches must never call back into a database or session.
/// * `rows(key)` returns the ids of the pairs with a key equal to `key`
///   (or its declared projection), a null equal to a null, each once;
///   `key_rows(key)` gives the same ids, as they are read, holding no more
///   of them than `search` does. So a key of more rows than memory holds is
///   read whole (RULES.md D34, D38). An error of its storage is given as an
///   id is.
/// * `remove` takes back one insert of that (key, id) pair, using the
///   declared projection when present; removing a pair with none left changes nothing.
/// * `load` is called only on an index that is empty, and nothing else
///   reads or writes it until it returns; it leaves the index as inserting
///   each entry would.
/// * After `discard`, no method but `search`, `nearest`, `rows`, `key_rows` and `estimate` is
///   called, and those only by readers that found the index before.
///   Streams retain the index until they close, independently of catalog
///   snapshots, so its pages cannot be reclaimed while they are read.
/// * `estimate` is only a statistic, and results never depend on it. `None`
///   is "not known cheaply", and the planner then estimates from the table's
///   statistics. For `Probe::Predicate` it prices fetching every table row.
/// * Methods may be called from several threads at once (`Send + Sync`). An
///   implementation guards its own state.
/// * No method may call back into the `Database` or its sessions (RULES.md
///   R-ERR-4). The `Database` docs say what happens if one does.
pub trait Index: Send + Sync {
    /// Distance candidates under [`NeighbourEntries`]' pruning contract,
    /// or `None` when the request needs an ordinary scan. By default, no
    /// capability. The returned stream retains this index.
    ///
    /// # Errors
    ///
    /// Storage errors, or SQLCODE -918 if its frontier cannot be reserved.
    fn nearest(self: Arc<Self>, _query: &NearestQuery, _budget: &Arc<crate::memory::MemoryBudget>) -> Result<Option<NeighbourEntries>> {
        Ok(None)
    }
    /// \[EXTENSION\] The adjacency it keeps of a graph's edges, read by
    /// path search as `nearest` is by a distance search (RULES.md
    /// D141); none by default. It may retain the index.
    fn adjacency(self: Arc<Self>) -> Option<Arc<dyn crate::graph::adjacency::Adjacency>> {
        None
    }
    /// \[EXTENSION\] The members of an element table it numbers, read by
    /// a GRAPH_TABLE's label tests (RULES.md D149); none by default.
    fn members(self: Arc<Self>) -> Option<Arc<dyn crate::graph::indexes::Members>> {
        None
    }
    /// \[EXTENSION\] The reachability it keeps of an edge table's edges,
    /// read by a GRAPH_TABLE's search to prune its starts (RULES.md
    /// D150); none by default.
    fn reachability(self: Arc<Self>) -> Option<Arc<dyn crate::graph::indexes::Reachability>> {
        None
    }
    /// \[EXTENSION\] Candidates of an approximate search, its query's
    /// `approximate` given, under [`Approximation`]'s relaxed contract, or
    /// `None` when the request needs an ordinary scan. `filter`, given of
    /// `FilterHint::InFilter`, may be asked of candidates before this
    /// returns, never after ([`RowFilter`]). By default, `nearest`.
    ///
    /// # Errors
    ///
    /// As `nearest`, and those of `filter`.
    fn approximate(
        self: Arc<Self>,
        query: &NearestQuery,
        budget: &Arc<crate::memory::MemoryBudget>,
        _filter: Option<&mut dyn RowFilter>,
    ) -> Result<Option<NeighbourEntries>> {
        self.nearest(query, budget)
    }
    /// \[EXTENSION\] Takes its structure into memory, or lets it go (ALTER
    /// INDEX LOAD, UNLOAD, vector design document §10.6). It is a hint, and
    /// changes nothing it holds. By default, nothing.
    ///
    /// # Errors
    ///
    /// Storage errors, or SQLCODE -918 if the memory cannot be reserved.
    fn reside(&self, _resident: bool) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] A snapshot, taken now, of the statistics a rank of its
    /// column reads (RULES.md D87); none by default. It may retain the index.
    ///
    /// # Errors
    ///
    /// As reading what it fixes.
    fn ranking_statistics(self: Arc<Self>) -> Result<Option<Arc<dyn crate::fulltext::rank::Statistics>>> {
        Ok(None)
    }
    /// A fixed projection of original keys, or none for exact keys.
    /// See [`KeyProjection`] for counts, candidate and recheck contracts.
    fn key_projection(&self) -> Option<Arc<dyn KeyProjection>> {
        None
    }
    /// \[DESIGN\] The envelopes a search for `probe` reads (RULES.md D134).
    /// Every entry it returns has a key whose envelope, as the index keys
    /// it, meets one of them. So a serializable read of its rows is of that
    /// region alone. It is empty if the search returns none. By default,
    /// none, and the read counts as of the whole table. It is asked with no
    /// storage lock held, before the search.
    fn read_region(&self, _probe: &Probe) -> Option<Vec<crate::spatial::Bounds>> {
        None
    }
    /// \[DESIGN\] Its keys as a tree of envelopes, which a join descends
    /// together with another index's (RULES.md D138). Its pairs, as a
    /// search's entries, may include entries of versions a reader does
    /// not see. None by default, and the join probes it instead.
    fn envelopes(&self) -> Option<Envelopes> {
        None
    }
    /// Adds an entry of `row` under `key`. Keys containing a null are
    /// inserted only into the index of a UNIQUE NULLS NOT DISTINCT
    /// constraint [ISO/IEC 9075-2:2023 §11.7], to be found by `rows`. A
    /// comparison with null is never true [X3.135-1986 §5.11 GR2], so no
    /// comparison probe matches them. `Probe::Predicate` may return them
    /// as extra candidates (D34).
    ///
    /// # Errors
    ///
    /// The index cannot hold the entry, or its storage fails.
    fn insert(&self, key: Key, row: RowId) -> Result<()>;
    /// \[DESIGN\] As `insert`, and whether the index holds no entry of
    /// another row under `key` once it is in. So a UNIQUE constraint need
    /// not look for one at the statement's end (`db/assignment.rs`). If two
    /// rows' entries are inserted at once, one of the two must say not, so
    /// the index decides as it inserts or after. It says not when unsure.
    /// By default, `insert`, then `rows` of `key`.
    ///
    /// # Errors
    ///
    /// As `insert`, and `rows`.
    fn insert_alone(&self, key: Key, row: RowId) -> Result<bool> {
        self.insert(key.clone(), row)?;
        Ok(self.rows(&key)?.iter().all(|&r| r == row))
    }
    /// \[DESIGN\] Whether it holds no entry at all, as a load into its table begins (RULES.md D532), if known cheaply.
    /// By default, not said.
    fn holds_none(&self) -> bool {
        false
    }
    /// \[DESIGN\] As `insert_alone` of a copy of `key` if `alone` is asked, else as `insert` of one, saying not alone. A method that
    /// encodes its keys need make no copy, because rows inserted together keep theirs (RULES.md D531). By default, those, of a clone.
    ///
    /// # Errors
    ///
    /// As `insert_alone` and `insert`.
    fn insert_from(&self, key: &Key, row: RowId, alone: bool) -> Result<bool> {
        if alone { self.insert_alone(key.clone(), row) } else { self.insert(key.clone(), row).map(|()| false) }
    }
    /// \[DESIGN\] (RULES.md D1235) `insert_from` of each of `entries`, a group's, in the order the method takes them best. It gives
    /// whether each, in the order given, was alone. By default, `insert_from` of each in turn, which every method may keep.
    ///
    /// # Errors
    ///
    /// As `insert_from`.
    fn insert_sorted(&self, entries: &[(Key, RowId)], alone: bool) -> Result<Vec<bool>> {
        entries.iter().map(|(key, row)| self.insert_from(key, *row, alone)).collect()
    }
    /// \[DESIGN\] Adds every entry of `entries`, in any order, to the empty
    /// index, which nothing else reads or writes meanwhile. The default
    /// inserts them one by one. A method may build it whole instead, sorting
    /// the entries in a spill area of `work` as its `Area` asks
    /// (`spill::sorted_records`).
    ///
    /// # Errors
    ///
    /// Those of `insert`, of the entries, and of the spill area.
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, work: (&WorkAreas, Area)) -> Result<()> {
        let _ = work;
        for entry in entries {
            let (key, row) = entry?;
            self.insert(key, row)?;
        }
        Ok(())
    }
    /// \[DESIGN\] Adds every entry of `entries`, in any order, as `load`
    /// does, to an index that writers may change meanwhile. A CREATE INDEX
    /// build uses it, and the writes keep the index up to date as it fills
    /// (`db/indexes.rs`). By default, `insert`, one by one. A method may
    /// build it whole beside the writers' entries and keep both (RULES.md D139).
    ///
    /// # Errors
    ///
    /// As `load`.
    fn load_beside_writers(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, work: (&WorkAreas, Area)) -> Result<()> {
        let _ = work;
        for entry in entries {
            let (key, row) = entry?;
            self.insert(key, row)?;
        }
        Ok(())
    }
    /// Takes back one entry of `row` under `key`, if there is one.
    ///
    /// # Errors
    ///
    /// Its storage fails.
    fn remove(&self, key: &Key, row: RowId) -> Result<()>;
    /// The rows with an entry under this key, each once. Used to enforce
    /// UNIQUE [X3.135-1986 §6.4 GR2].
    ///
    /// # Errors
    ///
    /// Its storage fails.
    fn rows(&self, key: &Key) -> Result<Vec<RowId>>;
    /// \[DESIGN\] The rows with an entry under this key, each once, read as
    /// they are taken. A referential search reads them
    /// (`db/integrity/references.rs`), and may stop at the first. It holds
    /// the index, as `search` does.
    /// By default, those `rows` gives, gathered first.
    fn key_rows(self: Arc<Self>, key: &Key) -> RowIds {
        match self.rows(key) {
            Ok(found) => Box::new(found.into_iter().map(Ok)),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    }
    /// How many rows the probe would return, if known cheaply, for the
    /// planner's statistics. For `Probe::Predicate`, count all candidates,
    /// including those the full WHERE check will reject (D34).
    fn estimate(&self, probe: &Probe) -> Option<usize>;
    /// \[DESIGN\] How many distinct keys it holds, near enough, if it knows. The planner estimates the rows of an equality on all its
    /// columns as its table's rows over them (RULES.md D35). It is asked inside planning, so it makes no pass over the index. One that must
    /// count them first gives none, and makes that work due (`maintenance_due`) for the database's maintenance. By default, not known.
    fn distinct_keys(&self) -> Option<f64> {
        None
    }
    /// \[DESIGN\] What it knows of its size cheaply, without a pass over it (INDEX_STATISTICS, RULES.md D522). By default, nothing.
    fn sizes(&self) -> IndexSizes {
        IndexSizes::default()
    }
    /// \[DESIGN\] Whether work is due that the index leaves to the database's maintenance (`maintain`), as a count of its keys asked for.
    /// It is asked as planning reads its statistics, so it should be quick. By default, none.
    fn maintenance_due(&self) -> bool {
        false
    }
    /// \[DESIGN\] Does the work due (`maintenance_due`), on the database's
    /// maintenance thread, or when it is asked to (`Database::maintain`).
    /// It gives whether it did any, so it is called again. By default, none.
    ///
    /// # Errors
    ///
    /// The index cannot do it, and it is tried again later.
    fn maintain(&self) -> Result<bool> {
        Ok(false)
    }
    /// \[DESIGN\] The pages it reads to find the entries `probe` selects, if it knows. The planner weighs each as one level of a descent
    /// (PLANNER.INDEX_DESCENT_COST). By default, not known, and the planner takes the levels of a tree over its table's rows.
    fn probe_pages(&self, _probe: &Probe) -> Option<f64> {
        None
    }
    /// \[DESIGN\] The pages of a probe's that the buffer pool misses, of those `probe_pages` counts, if it knows. The planner prices each
    /// as a page its table's fetches miss (`TableStorage::miss_cost`). By default, not known, and the planner takes them held.
    fn probe_missed(&self) -> Option<f64> {
        None
    }
    /// The entries the probe selects, each (key, row) pair once, read as they are taken, in `order` if the method is ordered. It holds the
    /// index (`self: Arc<Self>`), so what it gives may outlive the call that asked, as a cursor's rows do. An error of its storage is an
    /// entry.
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Entries;
    /// \[DESIGN\] As `search`, told whether the entries' rows are read, so a
    /// method groups them for their reads only then (RULES.md D85). By default, `search`.
    fn search_for(self: Arc<Self>, probe: &Probe, order: KeyOrder, _reading: bool) -> Entries {
        self.search(probe, order)
    }
    /// \[DESIGN\] (RULES.md D821) The entries `search` finds, each key as the bytes the index holds, if it holds them so. A caller
    /// compares a row's key with them as bytes. By default, none, and the caller takes `search_for`'s keys.
    fn search_encoded(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Option<Encoded> {
        None
    }
    /// \[DESIGN\] (RULES.md D881) Itself as it finds a whole key's entries by their first bytes, if it does. By default, none.
    fn key_probe(&self) -> Option<&dyn KeyProbe> {
        None
    }
    /// \[DESIGN\] (RULES.md D857) Pins the index for the calling thread until the pin is dropped, as `TableStorage::pin` pins a table.
    fn pin(&self) -> Option<crate::engine::tree::Pinned<'_>> {
        None
    }
    /// \[DESIGN\] (RULES.md D297) The entries `search` finds in ascending order, cut by keys
    /// into up to `most` ranges searched apart, in order. By default, none, the entries uncut.
    fn ranges(self: Arc<Self>, _probe: &Probe, _most: usize) -> Option<Vec<Entries>> {
        None
    }
    /// What finds this index again when the database is opened
    /// (`IndexMethod::open`), kept in the catalog. By default, nothing.
    fn locator(&self) -> Vec<u8> {
        Vec::new()
    }
    /// The index was dropped. Past its last reference, unread and unwritten, it may release its
    /// storage, and earlier snapshots' readers search it until then. By default, nothing.
    fn discard(&self) {}
    /// \[EXTENSION\] Options of its table or of it that change in place
    /// changed, and `on` holds them now (RULES.md D41), as for
    /// `TableStorage::reconfigure`. By default, nothing.
    fn reconfigure(&self, _on: (&TableDesc, &IndexDesc)) {}
    /// \[EXTENSION\] (RULES.md D106) The rows whose XML value may hold a node `lookup` selects, each once, as they are taken. They are
    /// a superset, each row's visible value checked again by the caller (`XmlLookup::matches`), as a function lookup's are (D34). It
    /// holds the index, as `search` does. By default, none, for an index of no XML lookup.
    fn xml_rows(self: Arc<Self>, _lookup: &xml::XmlLookup) -> Option<RowIds> {
        None
    }
    /// \[EXTENSION\] (RULES.md D106) Of an index that holds a row's nodes, the rows `query` holds of, or may, from its entries alone, each
    /// once. One that may is checked (`XmlQuery::matches`), and one not given does not hold. It holds the index. By default, none, for
    /// an index whose rows are each checked.
    fn xml_answers(self: Arc<Self>, _query: &xml::XmlQuery) -> Option<xml::XmlAnswers> {
        None
    }
    /// \[EXTENSION\] (RULES.md D106, D35) What `xml_rows` of `lookup` costs,
    /// if it answers XML lookups. It is only a statistic. By default, none.
    fn xml_cost(self: Arc<Self>, _lookup: &xml::XmlLookup) -> Option<xml::XmlCost> {
        None
    }
}
