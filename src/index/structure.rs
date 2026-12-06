//! \[DESIGN\] The contract of an index, `Index`: what an `IndexMethod`
//! makes, which holds entries of keys and rows, counted, and answers the
//! probes its method declares (RULES.md D34, D85, D443).

use std::sync::Arc;

use super::{
    Approximation, ConcurrentLoad, Encoded, Entries, Envelopes, IndexSizes, Key, KeyOrder, KeyProbe, KeyProjection, LoadKind, NearestQuery,
    NeighbourEntries, PreparedLoad, Probe, RowFilter, RowIds, SortedLoad, SpreadLoad, Walk, xml,
};
use crate::catalog::{IndexDesc, TableDesc};
use crate::error::Result;
use crate::spill::{Area, WorkAreas};
use crate::storage::RowId;

pub mod ranked;

use ranked::Ranked;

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
/// * Callers insert a key containing a null only into the index of a UNIQUE NULLS NOT DISTINCT constraint (`IndexDesc::nulls`), and probe
///   only with probes the method supports. No comparison probe selects such a key. `Probe::Predicate` may return one as an extra candidate.
/// * Unless `key_projection` declares the D85 projected-key contract, counts and returned keys refer to the original inserted keys. With a
///   projection they refer to projected keys. `rows`/`key_rows` give projection-equality candidates, and readers recheck original row
///   values. Such an index cannot provide SQL key order or covering reads.
/// * For comparison probes and `Probe::All`, `search` gives exactly the (key, id) pairs inserted more often than removed whose key
///   satisfies the probe by the [X3.135-1986 §5.11] comparison rules (`Probe::All` gives every pair), each once, as it is read. It holds no
///   more of them in memory than a page's or a bucket's, so a probe of a whole index costs what is read of it, and the caller looks for a
///   cancel between entries (RULES.md D34, D44). A pair inserted or removed while it reads may or may not be given, and one held throughout
///   is given once. An error of its storage is given as an entry is, and callers read no further.
/// * For `Probe::Predicate`, `search` returns every matching inserted `(Key, RowId)` pair, each once. It may also return extra candidates,
///   each once. Keys contain inserted values unless `key_projection` explicitly declares their projection. The executor fetches visible row
///   versions and checks the full WHERE condition (RULES.md D34). The function's declaration and the method's support must hold for the
///   index's life. Estimates and searches must never call back into a database or session.
/// * `rows(key)` returns the ids of the pairs with a key equal to `key` (or its declared projection), a null equal to a null, each once;
///   `key_rows(key)` gives the same ids, as they are read, holding no more of them than `search` does. So a key of more rows than memory
///   holds is read whole (RULES.md D34, D38). An error of its storage is given as an id is.
/// * `remove` takes back one insert of that (key, id) pair, using the declared projection when present; removing a pair with none left
///   changes nothing.
/// * `load` is called only on an index that is empty, and nothing else reads or writes it until it returns; it leaves the index as
///   inserting each entry would.
/// * After `discard`, no method but `search`, `nearest`, `rows`, `key_rows` and `estimate` is called, and those only by readers that found
///   the index before. Streams retain the index until they close, independently of catalog snapshots, so its pages cannot be reclaimed
///   while they are read.
/// * `estimate` is only a statistic, and results never depend on it. `None` is "not known cheaply", and the planner then estimates from the
///   table's statistics. For `Probe::Predicate` it prices fetching every table row.
/// * Methods may be called from several threads at once (`Send + Sync`). An implementation guards its own state.
/// * No method may call back into the `Database` or its sessions (RULES.md R-ERR-4). The `Database` docs say what happens if one does.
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
    /// `approximate` given, under [`Approximation`](super::Approximation)'s relaxed contract, or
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
    /// INDEX LOAD, UNLOAD, vector_standard §10.6). It is a hint, and
    /// changes nothing it holds. By default, nothing.
    ///
    /// # Errors
    ///
    /// Storage errors, or SQLCODE -918 if the memory cannot be reserved.
    fn reside(&self, _resident: bool) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] Its statistics Rank of its column weighs by, if it
    /// keeps any (`ranked.rs`); none by default. It may retain the index.
    fn ranked(self: Arc<Self>) -> Option<Arc<dyn Ranked>> {
        None
    }
    /// A fixed projection of original keys, or none for exact keys.
    /// See [`KeyProjection`] for counts, candidate and recheck contracts.
    fn key_projection(&self) -> Option<Arc<dyn KeyProjection>> {
        None
    }
    /// \[DESIGN\] The envelopes a search for `probe` reads (RULES.md D134). Every entry it returns has a key whose envelope, as the
    /// index keys it, meets one of them. So a serializable read of its rows is of that region alone. It is empty if the search returns
    /// none. By default, none, and the read counts as of the whole table. It is asked with no storage lock held, before the search.
    fn read_region(&self, _probe: &Probe) -> Option<Vec<crate::spatial::Bounds>> {
        None
    }
    /// \[DESIGN\] Its keys as a tree of envelopes, which a join descends together with another index's (RULES.md D138). Its pairs, as a
    /// search's entries, may include entries of versions a reader does not see. None by default, and the join probes it instead.
    fn envelopes(&self) -> Option<Envelopes> {
        None
    }
    /// Adds an entry of `row` under `key`. Keys containing a null are inserted only into the index of a UNIQUE NULLS NOT DISTINCT
    /// constraint [ISO/IEC 9075-2:2023 §11.7], to be found by `rows`. A comparison with null is never true [X3.135-1986 §5.11 GR2], so
    /// no comparison probe matches them. `Probe::Predicate` may return them as extra candidates (D34).
    ///
    /// # Errors
    ///
    /// The index cannot hold the entry, or its storage fails.
    fn insert(&self, key: Key, row: RowId) -> Result<()>;
    /// \[DESIGN\] As `insert`, and whether the index holds no entry of another row under `key` once it is in. So a UNIQUE constraint
    /// need not look for one at the statement's end (`db/assignment.rs`). If two rows' entries are inserted at once, one of the two
    /// must say not, so the index decides as it inserts or after. It says not when unsure. By default, `insert`, then `rows` of `key`.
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
    /// \[DESIGN\] Adds every entry of `entries`, in any order, to the empty index, which nothing else reads or writes meanwhile. The
    /// default inserts them one by one. A method may build it whole instead, sorting the entries in a spill area of `work` as its
    /// `Area` asks (`spill::sorted_records`).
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
    /// \[DESIGN\] Adds every entry of `entries`, in any order, as `load` does, to an index that writers may change meanwhile. A CREATE
    /// INDEX build uses it, and the writes keep the index up to date as it fills (`db/indexes.rs`). By default, `insert`, one by one. A
    /// method may build it whole beside the writers' entries and keep both (RULES.md D139).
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
    /// \[DESIGN\] (RULES.md D1521) Its load of `kind` cut at its sort, if it is loaded so, which a parallel fill makes and sorts the
    /// records of on many threads (`db/fill.rs`). By default, none, and the fill hands `load` or `load_beside_writers` the entries in
    /// the order one thread reads them.
    fn sorted_load(&self, kind: LoadKind) -> Option<&dyn SortedLoad> {
        let _ = kind;
        None
    }
    /// \[DESIGN\] (RULES.md D1528) Its add split into the work that reads and the work that writes, if its load of `kind` adds each
    /// entry as a writer adds one, which a parallel fill does the first part of on many threads (`db/fill.rs`). By default, none.
    fn prepared_load(&self, kind: LoadKind) -> Option<&dyn PreparedLoad> {
        let _ = kind;
        None
    }
    /// \[DESIGN\] (RULES.md D1565) Its load of `kind` as adds that may run
    /// at once, if its structure takes them so, which a parallel fill runs
    /// on many threads (`db/fill.rs`). By default, none.
    fn concurrent_load(&self, kind: LoadKind) -> Option<&dyn ConcurrentLoad> {
        let _ = kind;
        None
    }
    /// \[DESIGN\] (RULES.md D1569) Its load of `kind` with a fill's workers to run its passes on, if it takes every entry before it
    /// writes any, which a parallel fill hands the entries in order (`db/fill.rs`). By default, none.
    fn spread_load(&self, kind: LoadKind) -> Option<&dyn SpreadLoad> {
        let _ = kind;
        None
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
    /// \[DESIGN\] Whether `row` has an entry under `key`. Recovery asks it of each row it touched as it mends an index (RULES.md
    /// D1497). A method that answers by a look up of the one entry, whose cost does not grow with the rows that share the key nor with
    /// the entries the index holds, says so by `holds_one`, and every built-in method does (RULES.md D2750). By default, whether `rows`
    /// gives it, which reads every row of the key.
    ///
    /// # Errors
    ///
    /// As `rows`.
    fn holds(&self, key: &Key, row: RowId) -> Result<bool> {
        let rows = self.rows(key)?;
        crate::index::visited(rows.len());
        Ok(rows.contains(&row))
    }
    /// \[DESIGN\] (RULES.md D2750) Whether `holds` looks up the one entry asked of, at a cost that does not grow with the rows that
    /// share its key. Recovery asks the entries of an index that does not one key at a time, each key's rows read once for every row of
    /// a batch that wants it (`db/recovery/mend.rs`). By default not, as the default `holds` reads `rows`.
    fn holds_one(&self) -> bool {
        false
    }
    /// \[DESIGN\] Takes back every entry of `row` under `key`, and gives whether it held any, or none if it cannot take them back so. A
    /// method that can takes them back in one pass over where they are, not a look up before each removal and one after the last, as
    /// recovery takes them back otherwise (RULES.md D1497). By default it cannot.
    ///
    /// # Errors
    ///
    /// Its storage fails.
    fn remove_every(&self, key: &Key, row: RowId) -> Result<Option<bool>> {
        let _ = (key, row);
        Ok(None)
    }
    /// \[DESIGN\] (RULES.md D3082) Retires the entry of `row` under `key`, of a version a write replaced or deleted that readers may
    /// still see, so the statistics it keeps leave it out until a remove takes it, or puts one back if not `retiring`. It gives
    /// whether it changed one. By default it keeps no such statistics, and changes none.
    ///
    /// # Errors
    ///
    /// Its storage fails.
    fn retire(&self, key: &Key, row: RowId, retiring: bool) -> Result<bool> {
        let _ = (key, row, retiring);
        Ok(false)
    }
    /// \[DESIGN\] (RULES.md D3870) After a read of row `row` through its entry under `key`, the entry, if it keeps a hint and the read
    /// went past it, stale or none, takes the leaf the read was answered in, if no writer owns its leaf then, else the repair is left
    /// to a later read (RULES.md D3871). A change that fails leaves the hint as it was. By default it keeps no hints, and changes nothing.
    fn mend_hint(&self, key: &Key, row: RowId) {
        let _ = (key, row);
    }
    /// As `mend_hint`, of an entry whose key is the bytes `key` as the index holds them.
    fn mend_hint_encoded(&self, key: &[u8], row: RowId) {
        let _ = (key, row);
    }
    /// \[DESIGN\] (RULES.md D3717) Makes the hint of the entry of `row` under `key`, if it keeps hints and holds the entry, the leaf
    /// noted for the row on this thread, its count kept. An update calls it of each entry its row kept once the row is in another leaf
    /// than its read found. By default it keeps no hints, and changes nothing.
    ///
    /// # Errors
    ///
    /// Its storage fails.
    fn rehint(&self, key: &Key, row: RowId) -> Result<()> {
        let _ = (key, row);
        Ok(())
    }
    /// \[DESIGN\] Holds back the change of shape its removals would make, as a B-link tree's taking out of leaves left sparse, until
    /// `reshape_held`, and gives whether it does. Recovery then takes back its entries on many threads at once, as their removals
    /// change only entries, so its pages, and those freed, do not hang on how the threads met (RULES.md D1497). By default it holds
    /// nothing back, and one thread takes back its entries.
    fn hold_shape(&self) -> bool {
        false
    }
    /// Makes the change of shape held back since `hold_shape`, on up to `threads` threads, the caller's own among them, so the result
    /// is the same however many, with no other operation on it under way.
    ///
    /// # Errors
    ///
    /// Its storage fails.
    fn reshape_held(&self, threads: usize) -> Result<()> {
        let _ = threads;
        Ok(())
    }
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
    /// \[DESIGN\] Everything it holds, for a test to compare (RULES.md D1529). By default, the entries of its search of every entry.
    ///
    /// # Errors
    ///
    /// Its storage's.
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(self: Arc<Self>) -> Result<super::Contents> {
        super::contents::of_entries(self.search(&Probe::All, KeyOrder::Ascending))
    }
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
    /// \[DESIGN\] (RULES.md D297) The keys, as it holds them, that cut the entries `search` finds in ascending order into
    /// up to `most` ranges searched apart, in order. Each is the last key of its range. By default, none, the entries uncut.
    fn cuts(&self, _probe: &Probe, _most: usize) -> Option<Vec<Vec<u8>>> {
        None
    }
    /// \[DESIGN\] (RULES.md D297, D1508) The entries `search` finds in ascending order, cut at `cuts`, keys `cuts` gave of
    /// this index or of its copy on another member of its replica group, each range searched apart, in order. Range n holds
    /// the keys above cut n - 1 up to cut n, including it, the last those above the last cut. None if it cannot cut them so,
    /// as by default.
    fn ranges_at(self: Arc<Self>, _probe: &Probe, _cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        None
    }
    /// \[DESIGN\] (RULES.md D1579) The keys, in an order of its entries every member of a replica group shares, that cut
    /// the candidates `nearest` or `approximate` finds of `query` into up to `most` parts searched apart. Each part's
    /// candidates come best first under the same contract as the whole search's, so the best rows of every part hold
    /// the best rows of the whole. By default, none, the search uncut.
    fn nearest_cuts(&self, _query: &NearestQuery, _most: usize) -> Option<Vec<Vec<u8>>> {
        None
    }
    /// \[DESIGN\] (RULES.md D1579) The candidates of part `n` of the search of `query` cut at `cuts`, keys
    /// `nearest_cuts` gave of this index or of its copy on another member, as `nearest` gives them of a query
    /// asking nothing approximate and as `approximate` gives them of one that does, `filter` asked as it asks it.
    /// Part n holds the candidates above cut n - 1 up to cut n, including it, the last those above the last cut. A
    /// part is never searched wider on its own. None if it cannot cut them so, as by default.
    ///
    /// # Errors
    ///
    /// As `nearest` and `approximate`.
    fn nearest_part(
        self: Arc<Self>,
        _query: &NearestQuery,
        _budget: &Arc<crate::memory::MemoryBudget>,
        _filter: Option<&mut dyn RowFilter>,
        _part: (&[Vec<u8>], usize),
    ) -> Result<Option<NeighbourEntries>> {
        Ok(None)
    }
    /// \[DESIGN\] (RULES.md D1584) Of an index whose nearest reads are cut into shares of one whole search (`index/shares.rs`), what
    /// that search walks and gives of `approximation` of its key's column `column`. By default none, its parts searched apart.
    fn nearest_walk(&self, _column: usize, _approximation: &Approximation) -> Option<Walk> {
        None
    }
    /// \[DESIGN\] (RULES.md D1584) Whether this copy may search the parts of a nearest read of its key's column `column` another copy
    /// cut at `cuts`, asked once for all of a part's morsels. By default it may, each part checked as it is searched.
    fn nearest_holds(&self, _column: usize, _cuts: &[Vec<u8>]) -> bool {
        true
    }
    /// \[DESIGN\] (RULES.md D1580, D1518) Of an index that searches the k nearest in rounds, what the first round of `approximation` of
    /// its key's column `column` reads, as the costing weighs its parts. By default none.
    fn nearest_round(&self, _column: usize, _approximation: &Approximation) -> Option<super::Round> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) Its search of the k nearest in rounds, if it searches `query` so (`index/rounds.rs`). By default
    /// none.
    fn nearest_rounds(self: Arc<Self>, query: &NearestQuery) -> Option<Arc<dyn super::NearestRounds>> {
        let _ = query;
        None
    }
    /// \[DESIGN\] (RULES.md D1584) The XXH3 of what decides which rows each part of its searches finds, beyond the rows the log gives
    /// it. A copy on another member searches a part this index cut only if its fingerprint is this one's. By default, none, nothing
    /// beyond its rows.
    fn fingerprint(&self) -> Option<u64> {
        None
    }
    /// \[DESIGN\] (RULES.md D1584) The sequence of the last change of its structure it logged or applied, for an index whose structure
    /// the log holds change by change. Two copies that applied the same changes in order give the same. By default, none.
    fn structure_seq(&self) -> Option<u64> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) A state it trained of its own that the log does not hold yet, by its generation, as its method
    /// writes it. By default, none.
    fn trained(&self) -> Option<(u64, Vec<u8>)> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) The log holds the state of `generation` that `trained` gave. By default, nothing.
    fn logged(&self, _generation: u64) {}
    /// \[DESIGN\] (RULES.md D1580) Takes `state`, which its copy on the primary trained and logged, in place of training. By default,
    /// it trains nothing, and is refused one.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if it takes none, or `state` is malformed. Its storage's.
    fn train_as(&self, _state: &[u8]) -> Result<()> {
        Err(crate::error::SqlError::new(crate::error::Code::Corrupt, "[DESIGN] a trained state is logged of an index that trains none"))
    }
    /// \[DESIGN\] (RULES.md D1580) Whether its database follows a log another replica writes, so it trains nothing of its own. By
    /// default, nothing.
    fn follow(&self, _following: bool) {}
    /// \[DESIGN\] (RULES.md D1584) Whether the log holds its structure change by change, so a copy applies its changes and recomputes
    /// none. A replay then neither builds it from its table's rows nor mends it. By default, no.
    fn logs_structure(&self) -> bool {
        false
    }
    /// \[DESIGN\] (RULES.md D1584) Gives it `sink`, which takes the changes of its structure from now on, or none. If `whole`, the
    /// sink's first run is the whole structure, which a copy takes in place of whatever it held, as an index just built is logged. By
    /// default, nothing.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    fn link_to(&self, _sink: Option<Arc<dyn crate::engine::linked::LinkSink>>, _whole: bool) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] (RULES.md D1584) Applies the changes of its structure `deltas`, numbered from `first`, that another copy logged. It
    /// says whether it lost the stream of them, as a change of a part it never held, so it waits for a run of the whole structure. By
    /// default refused.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if its structure is not logged, or `deltas` are malformed. Its storage's.
    fn apply_linked(&self, _first: u64, _deltas: &[u8]) -> Result<crate::engine::linked::Applied> {
        Err(crate::error::SqlError::new(crate::error::Code::Corrupt, "[DESIGN] a change of structure is logged of an index that logs none"))
    }
    /// \[DESIGN\] (RULES.md D1584) Holds a run of its whole structure begun and not ended, as a copy that replayed its definition does
    /// until the run that follows it ends. By default, nothing.
    fn begin_run(&self) {}
    /// \[DESIGN\] (RULES.md D1584) Makes it wait for a run of its whole structure, as an index built again of its rows in place of one
    /// that lost the stream. By default, nothing.
    fn await_whole(&self) {}
    /// \[DESIGN\] (RULES.md D1584) The part of it that takes its entries from the rows a copy replays, though the log holds its
    /// structure, as a hybrid index's text part. Recovery and a copy following mend or fill it alone. By default, none.
    fn unlogged_part(self: Arc<Self>) -> Option<Arc<dyn Index>> {
        None
    }
    /// \[DESIGN\] (RULES.md D1584) None if it applied no run of its whole structure from the log, else whether the last it began ended,
    /// so a run a crash cut short is told from one applied whole. By default, none.
    fn whole_run(&self) -> Option<bool> {
        None
    }
    /// \[DESIGN\] (RULES.md D1584) Whether it waits for a run of its whole structure (`await_whole`). By default, never.
    fn awaits_whole(&self) -> bool {
        false
    }
    /// Empties the lists of its structure, as a copy whose pages were damaged holds lists its primary never held. By default, nothing.
    #[cfg(feature = "test-hooks")]
    fn scramble_structure(&self) {}
    /// \[DESIGN\] (RULES.md D1580) The state the log holds of it, which an index rebuilt in its place takes (`train_as`). None for a
    /// state not yet logged. By default, none.
    fn carried(&self) -> Option<Vec<u8>> {
        None
    }
    /// \[DESIGN\] (RULES.md D1580) What it trained, as `trained` writes it, and the rows of each of its lists, ascending, for a test to
    /// compare. By default, none.
    ///
    /// # Errors
    ///
    /// Its storage's.
    #[cfg(any(test, feature = "test-hooks"))]
    fn listed(&self) -> Result<Option<super::Listed>> {
        Ok(None)
    }
    /// \[DESIGN\] (RULES.md D1584) Adds `by` to every fingerprint it gives from now on, so a test may make a copy differ from the
    /// others. By default, nothing.
    #[cfg(any(test, feature = "test-hooks"))]
    fn skew_fingerprint(&self, _by: u64) {}
    /// The vector of `key` as the index would keep it, read back of its code if it codes its vectors, for a test to compare with
    /// what it holds (RULES.md D1584). By default, none, as it says nothing of it.
    ///
    /// # Errors
    ///
    /// Its storage's.
    #[cfg(any(test, feature = "test-hooks"))]
    fn kept_vector(&self, _key: &Key) -> Result<Option<Vec<f32>>> {
        Ok(None)
    }
    /// Each entry whose code, kept apart from its vector, is not its vector's under the index's codebook, for a test to check what
    /// recovery left (RULES.md D1584). By default, none, as it keeps no code apart.
    ///
    /// # Errors
    ///
    /// Its storage's.
    #[cfg(any(test, feature = "test-hooks"))]
    fn codes_apart(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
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
    /// \[EXTENSION\] (RULES.md D106) Itself as it answers XML lookups, if it does, reached as `adjacency` is. It may retain the
    /// index. By default, none, for an index of no XML lookup.
    fn xml(self: Arc<Self>) -> Option<Arc<dyn xml::XmlSearch>> {
        None
    }
}
