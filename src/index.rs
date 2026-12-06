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
#[cfg(any(test, feature = "test-hooks"))]
pub(crate) mod contents;
pub mod diskann;
mod key;
mod names;
#[cfg(test)]
pub(crate) use visited::VISITED;
pub(crate) use visited::visited;
mod visited;
pub use key::Key;
pub use names::{BTREE_METHOD, HASH_METHOD, ROUNDS_CUT, RTREE_METHOD, WALK_ORDER, nearest_cut_of, nearest_cut_order, scan_cut_order};
pub use rounds::{Coded, NearestRounds, Round};
mod counted;
#[cfg(test)]
pub(crate) mod cut_check;
mod entries;
#[cfg(test)]
pub(crate) use entries::searched;
pub use entries::{Encoded, EncodedEntries, EncodedEntry, Entries, KeyProbe, RowIds};
mod concurrent_load;
pub mod expression;
pub mod fulltext;
mod hash;
pub mod hnsw;
pub mod ivf;
pub mod json;
pub mod labels;
mod nearest;
mod prepared_load;
mod probe;
mod projection;
pub mod reachability;
mod rounds;
mod rtree;
mod shares;
mod sorted_load;
mod sparse;
mod spread_load;
mod stats;
mod structure;
mod temporary;
mod tree_cut;
mod uses;
pub(crate) mod vector;
pub mod xml;

pub use adjacency::{ADJACENCY_METHOD, AdjacencyMethod};
pub use blink::BTreeMethod;
pub use concurrent_load::ConcurrentLoad;
#[cfg(any(test, feature = "test-hooks"))]
pub use contents::Contents;

/// \[DESIGN\] (RULES.md D1580) What an index trained, as its method writes
/// it, and the rows of each of its lists, ascending, for a test to compare.
#[cfg(any(test, feature = "test-hooks"))]
pub type Listed = (Vec<u8>, Vec<Vec<u64>>);
pub use diskann::{DISKANN_METHOD, DiskAnnMethod};
pub use fulltext::{FULLTEXT_METHOD, FullTextMethod};
pub use hash::HashMethod;
pub use hnsw::{HNSW_METHOD, HnswMethod};
pub use ivf::{IVF_METHOD, IvfMethod};
pub use json::{JSON_METHOD, JsonMethod};
pub use labels::{LABELS_METHOD, LabelsMethod};
pub use nearest::{Approximation, FilterHint, NearestQuery, NearestSupport, NeighbourEntries, RowFilter, same_metric};
pub use prepared_load::{Begun, InTurn, Job, Pieces, Prepared, PreparedLoad, beside_only};
pub use probe::{ColumnComparison, KeyOrder, Predicate, Probe};
pub use projection::KeyProjection;
pub use reachability::{REACHABILITY_METHOD, ReachabilityMethod};
pub use rtree::{Envelopes, KeyPairs, RTreeMethod};
pub use shares::{Shares, Stamp, Walk, share_cuts, walks_alike};
pub use sorted_load::{Cut, LoadKind, RangeJob, SortedLoad, bounds_of, load_by_one, range_of, whole_only};
pub use sparse::{BLOCK_SIZE_OPTION, QUANTIZATION_OPTION, SPARSE_METHOD, SparseIndex, SparseMethod, VECTOR_TYPE};
pub use spread_load::SpreadLoad;
pub use structure::Index;
pub use structure::ranked::Ranked;
pub use temporary::{InstancePages, TemporaryIndexes};
pub use uses::{IndexSizes, Used, Uses, Using, part_of, used};
pub use vector::hybrid::{HYBRID_METHOD, HybridMethod};
pub use xml::{XML_PATH_METHOD, XML_PRIMARY_METHOD, XML_PROPERTY_METHOD, XML_VALUE_METHOD, XmlMethod};

use crate::catalog::{IndexDesc, TableDesc};
use crate::error::Result;
use crate::memory::Host;
use crate::storage::TableOption;
use crate::value::{CompOp, DataType};

/// \[DESIGN\] The most entries a built-in method's estimate counts. It is
/// fixed, not a setting (RULES.md D36), as it is what a method spends on its
/// own estimate. Past it an estimate is not cheap. The count is exact, not
/// a sample, so below it an estimate has no error and past it is a floor;
/// it is the planner's unknown row count too, so a range counted past it
/// is priced as one not counted (RULES.md D3894).
pub(crate) const MOST_COUNTED: usize = 1_000;
/// `MOST_COUNTED` as a count of rows, which the planner's estimates take.
pub(crate) const MOST_COUNTED_ROWS: f64 = 1_000.0;

/// \[EXTENSION\] A kind of index. It creates `Index`es and says which probes they answer.
///
/// Contract (RULES.md R-SAFE-3; checked for every built-in method, each
/// with the parts its capabilities say it serves, by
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
/// * `keys_expressions`, `holds_nulls` and `temporary_indexes` are fixed
///   for the method's life, and declare only what every index it makes
///   keeps the `Index` contract of: keys of expressions, keys with a null,
///   and an instance's pages (`TemporaryIndexes`).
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
    /// \[DESIGN\] As a database checkpoint begins, with writers going on,
    /// writes anew what an index keeps in memory where reading its pages
    /// back would rebuild it at more cost (RULES.md D2753). By default,
    /// nothing, for a method whose open rebuilds nothing.
    ///
    /// # Errors
    ///
    /// The method cannot write its files; the checkpoint is then not
    /// taken.
    fn fold(&self) -> Result<()> {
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
    /// \[EXTENSION\] Whether its indexes may have a key part that is an
    /// expression of their table's columns (RULES.md D92). If so,
    /// `create_on` takes a descriptor with `IndexDesc::expressions`, and its
    /// keys are those `IndexDesc::key_of` makes of each row. By default no,
    /// and CREATE INDEX of such a key part by it is refused (SQLCODE -103).
    fn keys_expressions(&self) -> bool {
        false
    }
    /// \[DESIGN\] Whether an index of it on `columns` key columns, not a
    /// constraint's, is given the keys of every row, those with a null
    /// among them (`IndexDesc::nulls`). A probe of its first columns then
    /// finds the rows of a null in the others (RULES.md D403). By default
    /// no, and a row whose key has a null has no entry.
    fn holds_nulls(&self, _columns: usize) -> bool {
        false
    }
    /// \[DESIGN\] Itself as it makes the entries of a temporary table's
    /// instance, in the instance's pages (RULES.md D49), if it can. By
    /// default none. CREATE INDEX of a temporary table by it is then refused
    /// (SQLCODE -103), and a UNIQUE constraint's index of one is a btree's.
    fn temporary_indexes(&self) -> Option<&dyn TemporaryIndexes> {
        None
    }
}
