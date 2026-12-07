//! \[DESIGN\] The rows of one table as an engine keeps them, the
//! `TableStorage` each `StorageEngine` makes, and the contract every
//! engine keeps (RULES.md R-SAFE-3).

use std::sync::Arc;

mod history;
pub use history::History;

use super::{
    Batches, Condition, Conjunction, Counts, DEFAULT_FETCH_COST, Garbage, Loading, LobLog, Near, Newest, Patch, Pieces, Region, Removed,
    Row, RowId, Rows, ScanOrder, Split, TableSizes, VettedBatches, batches_of, cost_of, unvetted,
};
use crate::catalog::TableDesc;
use crate::error::{Code, Result, SqlError};
use crate::log::Lsn;
use crate::stats::Statistics;
use crate::txn::{NO_TRANSACTION, ReadMode, Timestamp, TxCapabilities, TxId};

/// \[DESIGN\] The rows of one table. Row ids identify rows within the table.
///
/// The contract follows (RULES.md R-SAFE-3). `test/integration/contracts.rs` checks it for the built-in engines.
/// * `insert` returns an id that no live row has and that no deleted row ever had. So the undo log's `restore` can never collide with a
///   newer row.
/// * `get` returns exactly the live row with that id. `scan` yields every live row once, with its id, in an order of the engine's choosing.
///   `row_count` is the number of live rows. `count`'s counts sum to the rows `scan_batches` gives. An engine that cannot read a row (an
///   I/O error, a corrupt page) says so with an error, from `get` or as the scan's next item, never by leaving the row out.
/// * `update` and `delete` change a live row. They fail, changing nothing, for an id that is not live. `restore` makes a deleted row live
///   again under its old id.
/// * An engine declaring `Concurrency::Coordinator` may ignore `tx`.
/// * Costs are finite and not negative.
/// * Undo (`rollback_to`, `rollback`) reports any failure (RULES.md D19). `commit` does not fail after a successful `validate`.
/// * An engine declaring `Concurrency::Engine` shows transaction `tx` the rows committed at timestamps before `tx`, and its own changes. It
///   refuses a write to a row another open transaction wrote. `newest` names that transaction and stamps the newest committed version.
///   `write_newest` writes over that version only while its stamp is the one given, and fails with SQLCODE -911 otherwise. An engine that
///   declares itself serializable refuses at `validate`, with SQLCODE -911, a transaction that read what a transaction committed meanwhile
///   changed. Only the reads it was told to check count (`read_mode`).
/// * Methods may be called from several threads at once (`Send + Sync`). An implementation guards its state.
/// * No method may call back into the `Database` or its sessions (RULES.md R-ERR-4). The `Database` docs say what happens if one does.
pub trait TableStorage: Send + Sync {
    /// Adds `row` and returns its new id.
    ///
    /// # Errors
    ///
    /// The engine cannot store the row; the statement fails.
    fn insert(&self, tx: TxId, row: Row) -> Result<RowId>;

    /// \[EXTENSION\] Its side of a load, if it writes a load's rows straight as frozen groups (RULES.md D533).
    fn loading(&self) -> Option<&dyn Loading> {
        None
    }
    /// \[DESIGN\] As `insert` of a copy of `row`. An engine that stores rows encoded need not make the copy, because
    /// rows inserted together are still held by their statement (RULES.md D531). The default inserts a clone.
    ///
    /// # Errors
    ///
    /// As `insert`.
    fn insert_from(&self, tx: TxId, row: &Row) -> Result<RowId> {
        self.insert(tx, row.clone())
    }
    /// \[DESIGN\] Pins the table for the calling thread until the pin is dropped. Its reads and writes of the table meanwhile
    /// enter no epoch of their own (`BLinkTree::pin`, RULES.md D857). A statement holds the pin, never while the thread waits
    /// for a client, and never sends it to another thread. The default pins nothing, for an engine with nothing to pin.
    fn pin(&self) -> Option<crate::engine::tree::Pinned<'_>> {
        None
    }
    /// Replaces the live row `id` with `row`.
    ///
    /// # Errors
    ///
    /// No live row has that id, or the engine cannot store the row.
    fn update(&self, tx: TxId, id: RowId, row: Row) -> Result<()>;
    /// \[DESIGN\] As `update` with `row`, or `delete` with none. It returns the row replaced, as `tx` saw it, which an
    /// engine may find as it writes (RULES.md D417). The default reads the row, then writes.
    ///
    /// # Errors
    ///
    /// As `update` and `delete`; SQLCODE -910 if there is no such row.
    fn replace(&self, tx: TxId, id: RowId, row: Option<&Row>) -> Result<Row> {
        let old = self.get(tx, id)?.ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no row {id}")))?;
        row.map_or_else(|| self.delete(tx, id), |row| self.update(tx, id, row.clone())).map(|()| old)
    }
    /// \[DESIGN\] As `replace`, of a caller that reads only the columns `read` of the row replaced. Those hold their values and the others
    /// are null (RULES.md D875). With a `patch`, `row` holds the values of the columns it sets alone, the row keeps every other as it is,
    /// and its image is given (D916). The default is `replace`, every column read, of a row patched read whole (`Patch::whole`).
    ///
    /// # Errors
    ///
    /// As `replace`.
    fn replace_set(&self, tx: TxId, id: RowId, row: Option<&Row>, (patch, _read): (Option<Patch<'_>>, &[usize])) -> Result<Row> {
        super::rows::replace_whole(self, (tx, id), row, patch)
    }
    /// Removes the live row `id`.
    ///
    /// # Errors
    ///
    /// No live row has that id, or the engine cannot remove it.
    fn delete(&self, tx: TxId, id: RowId) -> Result<()>;
    /// Puts a deleted row back under its old id. The coordinator's undo log uses this, so an engine with `Undo::Log` must support it.
    ///
    /// # Errors
    ///
    /// The row cannot be put back; the coordinator then marks the table damaged.
    fn restore(&self, tx: TxId, id: RowId, row: Row) -> Result<()>;
    /// The live row `id`, if there is one.
    ///
    /// # Errors
    ///
    /// The engine cannot read the row.
    fn get(&self, tx: TxId, id: RowId) -> Result<Option<Row>>;
    /// \[DESIGN\] As `get`, of a statement that reads only `columns` of the row. The row has the table's degree, with those
    /// columns' values in their places. The others hold whatever the engine has at hand, or nulls if it read none. An engine
    /// that keeps columns apart reads only theirs. The default is `get`.
    ///
    /// # Errors
    ///
    /// As `get`.
    fn get_columns(&self, tx: TxId, id: RowId, _columns: &[usize]) -> Result<Option<Row>> {
        self.get(tx, id)
    }
    /// \[DESIGN\] As `get`, or `get_columns` of `columns` if named. The engine keeps `near` from read to read of a scan.
    /// The default ignores `near`.
    ///
    /// # Errors
    ///
    /// As `get`.
    fn get_near(&self, tx: TxId, id: RowId, columns: Option<&[usize]>, _near: &mut Near) -> Result<Option<Row>> {
        columns.map_or_else(|| self.get(tx, id), |columns| self.get_columns(tx, id, columns))
    }
    /// \[DESIGN\] As `get_near` of `columns`, with their values alone, in their order, appended to the row `out` (RULES.md D862). It
    /// returns whether the row is there, and leaves `out` as it was if not. The default picks the columns out of `get_near`'s row.
    ///
    /// # Errors
    ///
    /// As `get`.
    fn get_listed(&self, tx: TxId, id: RowId, columns: &[usize], (near, out): (&mut Near, &mut Row)) -> Result<bool> {
        Ok(super::rows::listed(self.get_near(tx, id, Some(columns), near)?, columns, out))
    }
    /// Every live row, once each, with its id. The rows have every column at its position, but only those in `columns` need hold
    /// their value. The others may hold anything (a column layout leaves them NULL), and callers do not read them (RULES.md D31).
    /// A row the engine cannot read is an error item, after which the scan may end. The scan holds what it reads (`self`), so it
    /// can outlive the call that started it, as a cursor reads its rows as it is fetched from.
    fn scan(self: Arc<Self>, tx: TxId, columns: &[usize]) -> Rows;
    /// As `scan`, for a statement that keeps only rows `conditions` all match, and checks every row itself. An engine may leave
    /// out rows that do not match. If it checks serializability, it may count as read only those that do. The default is `scan`.
    fn scan_where(self: Arc<Self>, tx: TxId, columns: &[usize], _conditions: &Conjunction) -> Rows {
        self.scan(tx, columns)
    }
    /// \[DESIGN\] The rows `scan_where` gives, or `scan` with no `conditions`, in no particular order, a batch of up to
    /// `BATCH_ROWS` of them at a time. A batch holds a vector for each of `columns`, in the order asked (RULES.md D31). It
    /// carries the columns of `_late` late if it can (D361). The default gathers `scan_where`'s rows, none late.
    fn scan_batches(self: Arc<Self>, tx: TxId, columns: &[usize], conditions: Option<&Conjunction>, _late: &[usize]) -> Batches {
        super::batch::scanned(self, tx, columns, conditions)
    }
    /// \[DESIGN\] (RULES.md D1266, D1267) As `scan_batches` of the columns and conditions `what`. The columns of `asked.0` are
    /// late if it can, and those of `asked.1` measured, which is late with their octet lengths and undecoded. Each batch comes
    /// with what its scan judged of it. The default judges nothing.
    fn scan_vetted(self: Arc<Self>, tx: TxId, what: (&[usize], Option<&Conjunction>), asked: (&[usize], &[usize])) -> VettedBatches {
        unvetted(self.scan_batches(tx, what.0, what.1, asked.0))
    }
    /// \[DESIGN\] The rows `scan_where` gives, or `scan` with no `conditions`, split into morsels of about `rows` rows each, for
    /// workers to read at once (RULES.md D290). None if it cannot split them. If it failed to split them, its scan then raises
    /// what failed. The default splits nothing.
    fn split(self: Arc<Self>, _tx: TxId, _columns: &[usize], _conditions: Option<&Conjunction>, _rows: usize) -> Option<Arc<dyn Split>> {
        None
    }
    /// \[DESIGN\] As `split`, cut where another member's was (`Split::cuts`, RULES.md D1508). The default cuts nothing.
    fn split_at(self: Arc<Self>, _tx: TxId, _cols: &[usize], _conditions: Option<&Conjunction>, _at: &[RowId]) -> Option<Arc<dyn Split>> {
        None
    }
    /// \[DESIGN\] The columns, by their places, in whose order `scan_ordered` gives its rows, any first of them (RULES.md D31).
    /// The default names none.
    fn ordered_by(&self) -> Vec<usize> {
        Vec::new()
    }
    /// \[DESIGN\] The rows `scan_where` gives, or `scan` with no `conditions`, in the order of the columns `keys`, the first of
    /// `ordered_by`. Each key ascends as ORDER BY sorts it [X3.135-1986 §8.3 GR3b], or descends if `backward`. Nulls go where
    /// it puts them, and ties come in no particular order. None if it cannot give them so. Of `most`, no more than the first
    /// `most` rows are read, so it may leave out any after them, as FETCH FIRST asks (`exec/limit.rs`). The default gives none.
    fn scan_ordered(
        self: Arc<Self>,
        _tx: TxId,
        _columns: &[usize],
        _order: ScanOrder<'_>,
        _conditions: Option<&Conjunction>,
    ) -> Option<Rows> {
        None
    }
    /// \[DESIGN\] The rows `scan_ordered` gives, by batch, of `columns`. None if it gives none. The default gathers its rows.
    fn scan_ordered_batches(
        self: Arc<Self>,
        tx: TxId,
        columns: &[usize],
        order: ScanOrder<'_>,
        conditions: Option<&Conjunction>,
    ) -> Option<Batches> {
        self.scan_ordered(tx, columns, order, conditions).map(|rows| batches_of(rows, columns))
    }
    /// \[DESIGN\] Whether `scan_batches` gives its rows without making each. If so, a statement given rows a few at a time, as a
    /// cursor's is, reads them by batch too, a batch read ahead of what it is given. The default is false, because its batches
    /// are its rows gathered.
    fn reads_by_batch(&self) -> bool {
        false
    }
    /// \[DESIGN\] (RULES.md D351) Counts that sum to the rows `scan_batches` gives `tx` with no conditions. They are read once
    /// asked for, and the read is noted as the scan's. None if it cannot count faster, which is the default.
    fn count(self: Arc<Self>, _tx: TxId) -> Option<Counts> {
        None
    }
    /// \[DESIGN\] (RULES.md D1181) The rows `scan_batches` gives `tx` of `columns` with no conditions. Rows it holds whole come as
    /// their summaries (`Piece::Whole`) and the rest by batch. They are read once asked for, and the read is noted as the scan's.
    /// The default gives none.
    fn summarized(self: Arc<Self>, _tx: TxId, _columns: &[usize]) -> Option<Pieces> {
        None
    }
    /// \[DESIGN\] Whether it keeps its rows by column, so a serial scan by batch outruns workers making rows (RULES.md D291). The default
    /// is false.
    fn keeps_columns(&self) -> bool {
        false
    }
    /// The number of live rows. The planner uses it as a statistic.
    fn row_count(&self) -> usize;
    /// \[DESIGN\] Its bytes, and its columns' if `columns` (TABLE_STATISTICS, COLUMN_STORAGE, D522, D1165). The default gives none.
    fn sizes(&self, _columns: bool) -> Option<TableSizes> {
        None
    }
    /// \[EXTENSION\] What it counted of its frozen groups and its reads by hints, for TABLE_ACTIVITY (D2682, D3718). By default none.
    fn activity(&self) -> super::EngineCounts {
        super::EngineCounts::default()
    }
    /// `tx` is about to read, by `get`, the rows an index chose by `condition`. Its result depends on every row the condition
    /// matches. An engine checking serializability must count them all as read, rows added or changed to match meanwhile too
    /// (phantoms). The default does nothing, for an engine whose isolation is the coordinator's.
    ///
    /// # Errors
    ///
    /// The engine cannot record the read; the statement fails.
    fn read_by_condition(&self, _tx: TxId, _condition: &Condition) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] As `read_by_condition`, of the rows `conjunction` matches, as `scan_where` of them reads them, consuming
    /// `columns` and the conjunction's own, though no row is read here. A caller that needs only the read noted, not the rows,
    /// tells it so (RULES.md D1465). The default does nothing, as that of `read_by_condition`.
    ///
    /// # Errors
    ///
    /// As `read_by_condition`.
    fn read_by_conjunction(&self, _tx: TxId, _columns: &[usize], _conjunction: &Conjunction) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] As `read_by_condition`, of the rows a spatial index chose by their envelopes (RULES.md D134). The default
    /// notes a read of the whole table, which is never narrower than the region.
    ///
    /// # Errors
    ///
    /// As `read_by_condition`.
    fn read_by_region(&self, tx: TxId, _region: &Region) -> Result<()> {
        self.read_by_condition(tx, &Condition { columns: Vec::new(), probe: crate::index::Probe::All })
    }
    /// The newest state of row `id` and any change to it not yet committed, whichever transaction made them, for checking
    /// UNIQUE [X3.135-1986 §6.4 GR2] against rows `tx` may not see. The default gives the row as `tx` sees it, for an engine
    /// whose isolation is the coordinator's, where no other transaction's change is pending.
    ///
    /// # Errors
    ///
    /// As `get`.
    fn newest(&self, tx: TxId, id: RowId) -> Result<Newest> {
        Ok(Newest::of(self.get(tx, id)?))
    }
    /// \[DESIGN\] The writer and the stamp of `newest` alone, read with no older version (RULES.md D747). The default takes
    /// them from `newest`.
    ///
    /// # Errors
    ///
    /// As `get`.
    fn newest_writer(&self, tx: TxId, id: RowId) -> Result<(Option<TxId>, Timestamp)> {
        self.newest(tx, id).map(|newest| (newest.writer, newest.stamp))
    }

    /// \[EXTENSION\] As `update` with `row`, or `delete` with none, of the newest committed version of row `id`. `newest` gave
    /// that version's stamp as `seen`, though it committed after `tx`'s snapshot. This is how a statement reading at a snapshot
    /// of its own [ISO/IEC 9075:1992 §4.28] changes a row another transaction changed meanwhile. The caller checks its search
    /// condition against that version (RULES.md D29). The default is `update` or `delete`, for an engine whose isolation is the
    /// coordinator's, where no version is newer than the transaction sees. An engine declaring `Concurrency::Engine` implements it.
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if another open transaction changed the row, or its newest committed version's stamp is not `seen`; as `update`.
    fn write_newest(&self, tx: TxId, id: RowId, row: Option<&Row>, _seen: Timestamp) -> Result<()> {
        row.map_or_else(|| self.delete(tx, id), |row| self.update(tx, id, row.clone()))
    }
    /// \[DESIGN\] (RULES.md D443) Notes that the version `tx`'s write of row `id` replaced shares the entries of each index
    /// whose key reads only columns of `unchanged`. It returns those columns, which `gc` gives back. The default returns none.
    fn keep_entries(&self, _tx: TxId, _id: RowId, _unchanged: u64) -> u64 {
        0
    }

    // ----- Cost model. The unit, 1.0, is reading one whole row in sequence. -----

    /// Cost of reading every row when the query needs only `columns`.
    /// The default is a row store's, which reads whole rows whatever columns are needed.
    fn scan_cost(&self, _columns: &[usize]) -> f64 {
        cost_of(self.row_count())
    }
    /// \[DESIGN\] The share of its rows a scan told `conditions` (`scan_where`) reads. The engine finds it from what it keeps
    /// of them, such as the least and greatest values of blocks of rows (RULES.md D31). The planner scales `scan_cost` by it,
    /// and estimates the scan's filter to keep no more rows than it reads. The default is 1, every row.
    fn scan_share(&self, _conditions: &Conjunction) -> f64 {
        1.0_f64
    }
    /// Cost of one `get` by row id of `columns` of its columns (RULES.md D1097). The default is a random read in a row store,
    /// whatever is read.
    fn fetch_cost(&self, _columns: usize) -> f64 {
        DEFAULT_FETCH_COST
    }
    /// The extra cost of a page the buffer pool missed over one it holds, for each page an index's probe misses
    /// (`Index::probe_missed`). The default is none.
    fn miss_cost(&self) -> f64 {
        0.0_f64
    }
    /// What the engine knows of its rows, for the planner's estimates (`stats.rs`). Each engine answers what its layout tells
    /// it. The default is nothing, and the planner then assumes its defaults.
    fn statistics(&self) -> Option<Arc<dyn Statistics>> {
        None
    }
    /// As `statistics`, asked while the maintenance runs on threads of its own, which would make a table's first pass at
    /// once. An engine may then make that pass itself on the asking thread, so a plan does not turn on which thread came
    /// first (RULES.md D3200). The default is `statistics`.
    fn statistics_first(&self) -> Option<Arc<dyn Statistics>> {
        self.statistics()
    }
    /// The passes that gathered them, for the database to note when one was made (COLUMN_STATISTICS, RULES.md D991). The default is none.
    fn statistics_passes(&self) -> u64 {
        0
    }
    /// Gathers the statistics `statistics` gives anew, now. The default has nothing to gather.
    ///
    /// # Errors
    ///
    /// The engine cannot read its rows; the statistics are left as they were.
    fn analyze(&self) -> Result<()> {
        Ok(())
    }

    // ----- Transactions (see txn.rs). The defaults suit an engine that lets the coordinator do undo and locking. An
    // engine declaring `Undo::Native` or `Concurrency::Engine` implements these. -----

    /// What the engine does for transactions itself. The default is nothing, and the coordinator keeps the undo log and the locks.
    fn capabilities(&self) -> TxCapabilities {
        TxCapabilities::default()
    }
    /// Transaction `tx` joins this table at its first write, or, for an engine declaring `Concurrency::Engine`, at its first
    /// read. `tx` is its start timestamp. It reads at `snapshot`, seeing what committed at or before it, every such commit
    /// having ended (RULES.md D29). Only a table whose `begin` succeeded is asked to `validate`, `commit` or `rollback`.
    ///
    /// # Errors
    ///
    /// The engine cannot take part in the transaction; the statement fails.
    fn begin(&self, _tx: TxId, _snapshot: Timestamp) -> Result<()> {
        Ok(())
    }
    /// \[EXTENSION\] How `tx` reads from now, at a level below SERIALIZABLE [ISO/IEC 9075:1992 §4.28] (RULES.md D29). It reads as of
    /// `mode.snapshot`, which is the same as or later than the one before. Unless `mode.checked`, what it reads is not checked at
    /// `validate`. A write to a row committed after the snapshot is still refused, so no update is lost. The engine is told once `tx` has
    /// begun here, and whenever the mode changes. The default does nothing, for an engine that reads at the snapshot `tx` began at and
    /// checks every read. That is SERIALIZABLE, which shows none of the phenomena a weaker level would [§14.1 GR5].
    ///
    /// # Errors
    ///
    /// The engine cannot change how `tx` reads; the statement fails.
    fn read_mode(&self, _tx: TxId, _mode: ReadMode) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] (RULES.md D34) Whether every reader sees row `id`'s one version, whose index entries are then all there are of it, and
    /// has since `mark` (`visible_mark`), taken before the entry was read. An index-only scan then takes the row's indexed values from an
    /// entry without reading the row. It is true only once nothing a reader may still see of the row differs. It turns false before a write
    /// of the row is made, and before the write's index entries are, so a reader that finds an entry of a version it may not see finds it
    /// false. It turns true only after the entries of the versions a write superseded are taken back. A scan copies entries from its index
    /// before it asks of them, so one may have copied such an entry before it was taken back, and it is told false of a row that turned
    /// true since its mark. No read of the row is noted, because the scan's read of its condition (`read_by_condition`), which every entry
    /// it finds matches, covers it. The default is false, so every row is read.
    fn visible_to_all(&self, _id: RowId, _mark: u64) -> bool {
        false
    }
    /// \[DESIGN\] (RULES.md D34) What a scan asks `visible_to_all` with, taken before it reads an index's entries. The default is none.
    fn visible_mark(&self) -> u64 {
        0
    }
    /// \[DESIGN\] (RULES.md D34, D35, D1233) The share of its rows `visible_to_all` says true of once collection and the
    /// horizon have passed every write made so far. The planner prices by it the reads an index-only scan saves, the same just
    /// after a write as once settled. The default is none, for an engine that says it of no row.
    fn settled_share(&self) -> Option<f64> {
        None
    }
    /// \[DESIGN\] (RULES.md D34) An entry of a version of row `id`, which `gc`'s `removed` could not take back, has now been
    /// taken back (`txn/owed.rs`). The default does nothing.
    fn taken_back(&self, _id: RowId) {}
    /// \[DESIGN\] (RULES.md D29) From now on, `tx`'s writes here keep what every snapshot reads of the table. They fold rows into one that
    /// holds what they held together, as a compaction of the totals an assertion keeps (`db/assertions/kept.rs`). No other transaction's
    /// commit is refused for reading what they rewrite, and what `tx` reads is not checked. Only the database's own work asks this, of
    /// tables no statement writes. The default does nothing, so its writes are checked as any.
    ///
    /// # Errors
    ///
    /// `tx` has not begun here.
    fn preserving(&self, _tx: TxId) -> Result<()> {
        Ok(())
    }
    /// Marks a point that `rollback_to` can return to (statement atomicity).
    fn savepoint(&self, _tx: TxId) -> u64 {
        0
    }
    /// Undoes the changes `tx` made after `savepoint`.
    ///
    /// # Errors
    ///
    /// Any failure to undo. The coordinator then marks the table damaged and refuses every later statement on it (SQLCODE -914), because
    /// its contents are no longer a state any transaction produced.
    fn rollback_to(&self, _tx: TxId, _savepoint: u64) -> Result<()> {
        Ok(())
    }
    /// Commit, phase 1. `tx` is to commit at timestamp `at`, later than every timestamp given out before it. The engine checks what its
    /// isolation needs (RULES.md D29), which is that `tx` committing at `at` keeps what its concurrency control promises. That is all a
    /// `Persistence::Logged` or `None` engine promises here. Its changes are as durable as the log's commit record, written after this
    /// (RULES.md D25), and its `commit` has nothing left that could fail. An engine that keeps its own durability (`Forced`, `External`)
    /// also promises that its `commit` will succeed, as a participant of a two-phase commit prepares. Until `commit` or `rollback`, the
    /// changes of `tx` are committing at `at`. A transaction that started after `at` must not read past them as if they were not there.
    /// \[EXTENSION\] At `PREPARED` a branch over ranges prepares, or at `KEPT_AGAIN` (`txn/branches.rs`) one kept again after a crash,
    /// and a later `validate` at its timestamp must not fail (RULES.md D3776).
    ///
    /// # Errors
    ///
    /// The engine refuses, with SQLCODE -911 for a conflict with another transaction. Any other error means it cannot promise to commit, as
    /// only an engine keeping its own durability may. The transaction is rolled back in every engine.
    fn validate(&self, _tx: TxId, _at: Timestamp) -> Result<()> {
        Ok(())
    }
    /// Commit, phase 2. The changes of `tx` become committed at timestamp `at`, the same in every engine. It must not fail after
    /// a successful `validate`. A transaction that wrote nothing commits at its snapshot, with no `validate` before, because it
    /// read one committed state.
    fn commit(&self, _tx: TxId, _at: Timestamp) {}
    /// \[DESIGN\] Writes in place what `commit` made committed of `tx` (RULES.md D440). It is called after the locks of `tx` are
    /// released, and before a checkpoint.
    fn settle(&self, _tx: TxId) {}
    /// The log position before which every change of this table is durable in the engine itself, as of its last checkpoint.
    /// Recovery redoes and undoes from there (RULES.md D25, `db/recovery.rs`). The default is 0, for an engine that keeps
    /// nothing, as memory.
    fn durable_through(&self) -> Lsn {
        Lsn(0)
    }
    /// \[DESIGN\] Whether it keeps state outside its database's directory and log, which no state transfer carries (RULES.md D57).
    /// By default it is as its persistence says (`Persistence::kept_elsewhere`). A logged table whose engine keeps its rows
    /// elsewhere says yes.
    fn kept_elsewhere(&self) -> bool {
        self.capabilities().persistence.kept_elsewhere()
    }
    /// The rows of the versions superseded by commits at or before `as_of` and not yet collected, read as pulled. These are the
    /// versions whose index entries `gc` would take back, with their ids and what their successors kept (RULES.md D443). A
    /// checkpoint logs them, so recovery takes them back if a crash lost the collection (`db/checkpoint.rs`). The table's
    /// collection is held back meanwhile. The default gives none, for an engine keeping no versions.
    ///
    /// # Errors
    ///
    /// The engine cannot read a version; the checkpoint fails.
    fn garbage(self: Arc<Self>, _as_of: Timestamp) -> Garbage {
        Box::new(std::iter::empty())
    }
    /// What finds this table again when the database is opened (`StorageEngine::open_table`), kept in the catalog. It is
    /// meaningful only to the engine. The default is empty.
    fn locator(&self) -> Vec<u8> {
        Vec::new()
    }
    /// \[EXTENSION\] The table was dropped [ISO/IEC 9075:1992 §11.18 GR2]. Once the last reference to it goes, it is not read
    /// or written again, and may then release its storage. Until then, readers of earlier snapshots may still read it. The
    /// default does nothing, for a table that holds only memory.
    fn discard(&self) {}
    /// \[EXTENSION\] The table's options that change in place (`Rebuild::No`) changed, and `desc` holds them now (RULES.md D41).
    /// It is called once the change is published, never with a change that needs a rebuild. Such options tune the storage and
    /// change no result, so a table that cannot take one at once may take it when it is next made or opened. The default does
    /// nothing, for a table with no such options.
    fn reconfigure(&self, _desc: &TableDesc) {}
    /// Makes row `id` hold `row`, or be absent if `None`, whatever it holds now. Recovery replays and undoes logged changes so,
    /// and applying the same change twice is the same as applying it once. The default works through `get`, `update`,
    /// `restore` and `delete`, outside any transaction.
    ///
    /// # Errors
    ///
    /// The engine's, if it cannot store or remove the row.
    fn apply(&self, id: RowId, row: Option<Row>) -> Result<()> {
        super::rows::applied(self, id, row)
    }
    /// \[DESIGN\] The history it keeps for a following database's readers (`table/history.rs`, RULES.md D1502). By default none.
    fn history(&self) -> Option<&dyn History> {
        None
    }
    /// Collects versions. It removes the versions of rows that no transaction reading at or after `horizon` can read. It gives
    /// each removed version's row, with its id and what its successor kept, to `removed` as it goes, so their index entries
    /// are removed too, one each (`Index`). It never holds them all together. `removed` says whether every entry was removed.
    /// For a row whose entries were not, `visible_to_all` is false until each is (`taken_back`). It is called as a collection
    /// takes the table (RULES.md D920, D925). The end of a transaction that joined it collects only once the table's batch is
    /// long due, and the maintenance job's pass, a served session after its reply, a checkpoint and a close collect too. The
    /// default does nothing, for an engine that keeps no versions.
    ///
    /// # Errors
    ///
    /// The engine cannot read or remove them; they stay for a later call.
    fn gc(&self, _horizon: Timestamp, _removed: Removed<'_>) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Whether a transaction's end collects it at `horizon` now, or leaves it for later (RULES.md D451).
    fn collection_due(&self, _horizon: Timestamp) -> bool {
        true
    }
    /// Whether versions of it await collection (`gc`). The end of a transaction that wrote it collects them once a batch is
    /// due, and the maintenance job's pass collects the rest (RULES.md D920). The default is false.
    fn uncollected(&self) -> bool {
        false
    }
    /// \[DESIGN\] Whether work is due that the engine leaves to the database's maintenance thread (`maintain`), so no
    /// transaction's end waits for it. It is asked after each `gc`, so it should be quick. The default is false.
    fn maintenance_due(&self) -> bool {
        false
    }
    /// Whether its statistics are due and a plan read them since their last pass (RULES.md D473). The default is false.
    fn statistics_wanted(&self) -> bool {
        false
    }
    /// \[DESIGN\] Does some of the work due (`maintenance_due`), of rows committed at or before `horizon`, which precedes every
    /// snapshot. It runs on the database's maintenance thread, or when asked to (`Database::maintain`) with `now`, which does
    /// at once the work it would space out in time. It is never called twice at once. It returns whether it did any, so that
    /// it is called again.
    ///
    /// # Errors
    ///
    /// The engine cannot do it; it is tried again later.
    fn maintain(&self, _horizon: Timestamp, _now: bool) -> Result<bool> {
        Ok(false)
    }
    /// Every version a new index needs an entry for, with its row id, `columns` holding its values as for `scan`, among those
    /// made by transactions committed at or before `as_of`. These are each committed version a transaction reading at or after
    /// `horizon` may still read, and each version `gc` will report removed that none can. An index holds one entry per
    /// version, which `gc` takes back (`Index`), so it must have been given one. The default gives the rows as read outside
    /// any transaction, for an engine that keeps no versions.
    fn versions(self: Arc<Self>, _horizon: Timestamp, _as_of: Timestamp, columns: &[usize]) -> Rows {
        self.scan(NO_TRANSACTION, columns)
    }
    /// \[DESIGN\] (RULES.md D1520) `versions` in morsels of about `rows` rows for a parallel fill, as `split::unsplit_versions` tells.
    fn split_versions(self: Arc<Self>, _horizon: Timestamp, _as_of: Timestamp, _columns: &[usize], _rows: usize) -> Option<Arc<dyn Split>> {
        super::split::unsplit_versions()
    }
    /// \[DESIGN\] Makes each large object of `row`, about to be inserted by `tx` or to replace row `replacing`, one the table
    /// keeps for it (RULES.md D79). The default leaves each as it is. An engine keeping large objects copies one it does not
    /// keep for that row into objects of its own. It hands `log` each object's id and body with what keeps it, a chunk at a
    /// time, to keep and log at once.
    ///
    /// # Errors
    /// As reading `row`'s large objects, or keeping or logging one, fails.
    fn keep_lobs(&self, _tx: TxId, _replacing: Option<RowId>, _row: &mut Row, _log: LobLog<'_>) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Keeps object `id` of `body` as the log recorded it (`keep_lobs`), if it does not hold it. Recovery replays it
    /// so (RULES.md D25, D79).
    ///
    /// # Errors
    /// As writing it fails; SQLCODE -910 of an engine that keeps none.
    fn apply_lob(&self, id: u64, _body: &[u8]) -> Result<()> {
        Err(SqlError::new(Code::Api, format!("[DESIGN] the table keeps no large object, and is given object {id} of the log")))
    }
    /// \[DESIGN\] Notes the objects `ids` as awaiting collection when the checkpoint recovery began from was taken (`stale_lobs`).
    ///
    /// # Errors
    /// As the engine fails to note them, SQLCODE -910 for a poisoned lock (R-ERR-4).
    fn note_stale_lobs(&self, _ids: &[u64]) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Ends recovery. It frees the large objects recovery left that no row's newest version names (RULES.md D79).
    ///
    /// # Errors
    /// As reading a row fails.
    fn recovered(&self) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] The large objects awaiting collection, which a crash would leave kept. A checkpoint logs them, for recovery
    /// from it to free (RULES.md D79).
    ///
    /// # Errors
    /// As reading the garbage back fails.
    fn stale_lobs(&self) -> Result<Vec<u64>> {
        Ok(Vec::new())
    }
    /// Undoes every change `tx` made that the engine keeps itself, and forgets the transaction. It is also called after a
    /// failed `validate`.
    ///
    /// # Errors
    ///
    /// Any failure to undo, with the consequence described at `rollback_to`.
    fn rollback(&self, _tx: TxId) -> Result<()> {
        Ok(())
    }
}
