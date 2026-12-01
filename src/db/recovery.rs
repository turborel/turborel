//! \[DESIGN\] Recovery on start (RULES.md D25). A database is brought back
//! from its log in one of two ways. In the first the log's definitions are
//! its catalog. The database is recovered into a new one that has its
//! engines, index methods and functions registered but no schema
//! (`Database::recover`). In the second its last checkpoint is its catalog,
//! and its tables are reopened as the checkpoint left them (`db/files.rs`).
//! The log is read from where the checkpoint says, or from its start, in
//! four steps.
//!
//! 1. Analysis finds which transactions committed and where, and which
//!    rolled back and where. It finds which statements were undone
//!    (`StatementUndone`), which cancels their changes. It replays the
//!    definitions, without logging them again, but those the checkpoint
//!    holds.
//! 2. Undo runs in reverse order. It takes each change that does not stand,
//!    because its transaction did not commit or a statement undone
//!    canceled it, and whose undo the engine may not hold. A `Logged`
//!    table's pages hold every change logged before its `durable_through`,
//!    called L here. Of such a table it takes a change whose undo, the
//!    abort record or the statement's undone record, is not before L or
//!    never came. Of a `Forced` table it takes a change of a transaction a
//!    crash interrupted.
//! 3. Redo runs in order. It takes each change that stands, of a `Logged`
//!    table, at or after L, or whose commit record is. Its version in the
//!    pages, made before L, is not yet stamped committed. Of a `Forced`
//!    table it takes every change, because a transaction in doubt logged its
//!    commit record but may never have told the engine (RULES.md D25).
//! 4. The indexes are made whole, because index entries are not logged.
//!    They are rebuilt from their tables. Indexes reopened as the checkpoint
//!    left them are mended where recovery touched rows
//!    (`State::mend_indexes`). The transaction counter moves past every id
//!    and timestamp read.
//!
//! The row changes read are kept in a list that spills past
//! MEMORY.WORK_BYTES (`recovery/changes.rs`, RULES.md D38). Each pass reads
//! it a segment at a time. So recovery holds a work area's bytes of them
//! however much of the log it reads.
//!
//! A row is written by one transaction at a time, until it ends, so undoing
//! then redoing in log order leaves each row as the last change that stands
//! left it. Changes are applied with `TableStorage::apply`, which is
//! idempotent, so recovering again after a crash during recovery gives the
//! same result.

mod analysis;
mod changes;
mod groups;
mod stale;

use std::collections::HashMap;
use std::sync::Arc;

use analysis::Analysis;
pub(super) use changes::Touched;
use changes::{RowChange, decode_change, encode_change};

use super::indexes::IndexSpec;
use super::{Database, State};
use crate::catalog::IndexDesc;
use crate::disk::encoding::Encodings;
use crate::error::{Code, Result, SqlError};
use crate::index::{Index, Key};
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn};
use crate::spill::Area;
use crate::storage::RowId;
use crate::txn::Timestamp;
use crate::txn::{NO_TRANSACTION, Persistence, TxId};
use crate::value::types::TypeRegistry;

/// Which of the log's definitions reading it replays. They are all, or those
/// after the checkpoint whose image gave the others (`db/files.rs`). It also
/// says whose entries of versions awaiting collection are taken back
/// (`recovery/stale.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Definitions {
    /// Every one.
    All,
    /// Those at or after this position.
    From(Lsn),
    /// Every one, read by a database following from the checkpoint
    /// holding every record before this position, whose entries it takes
    /// back as it meets them (RULES.md D57, D920).
    Following(Lsn),
}

/// How reading the log replays definitions. It holds which it replays
/// (`Definitions`). It holds those each transaction made, each with its
/// place in the log, until the commit record makes them or the abort record
/// forgets them. It also holds the large objects of a transaction that made
/// definitions until those are made, because a large object's table may be
/// among them (RULES.md D79).
struct Replaying {
    definitions: Definitions,
    pending: HashMap<TxId, Vec<(Lsn, Change)>>,
    lobs: HashMap<TxId, Vec<(Lsn, Change)>>,
}

impl Replaying {
    /// [ISO/IEC 9075-2:2023 §17.8 GR3d] Forgets the definitions `tx` made
    /// from `from` on, because a failed statement or a rollback to a
    /// savepoint canceled them.
    fn cancel(&mut self, tx: TxId, from: Lsn) {
        if let Some(made) = self.pending.get_mut(&tx) {
            made.retain(|(at, _)| *at < from);
        }
    }

    /// Whether a definition made at `lsn` is replayed.
    fn replays(&self, lsn: Lsn) -> bool {
        match self.definitions {
            Definitions::All | Definitions::Following(_) => true,
            Definitions::From(at) => lsn >= at,
        }
    }
}

/// What recovery did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Records read.
    pub records: u64,
    /// Definitions replayed, such as `<schema>`s and indexes.
    pub definitions: u64,
    /// Transactions that changed rows or definitions and committed.
    pub committed: u64,
    /// Transactions that changed rows or definitions and did not commit.
    /// They rolled back, or were interrupted after changing rows.
    pub not_committed: u64,
    /// Row changes redone.
    pub redone: u64,
    /// Row changes undone.
    pub undone: u64,
    /// Bytes cut from the end of the log as it opened. They are what writes
    /// a crash interrupted left, of records never synced, so they hold no
    /// committed transaction (`OpenedLog::cut`).
    pub cut: u64,
}

/// The most entries of one row under one key mending takes back.
const MOST_ENTRIES: usize = 1_024;

/// Takes back every entry of `row` under `key` in `index`.
///
/// # Errors
///
/// The index's. SQLCODE -910 if it still holds the row at the bound.
fn take_back(index: &dyn Index, key: &Key, row: RowId) -> Result<()> {
    for _ in 0..MOST_ENTRIES {
        if !index.rows(key)?.contains(&row) {
            return Ok(());
        }
        index.remove(key, row)?;
    }
    Err(SqlError::new(Code::Api, format!("[DESIGN] an index holds row {row} under one key after {MOST_ENTRIES} removals")))
}

/// Whether `change` was made in the storage its table has now. A table not
/// in the catalog was dropped. A table of another generation was given a
/// new storage by ALTER TABLE, its rows copied there by changes logged after
/// (`db/ddl.rs`). Or it is another table defined under the name of one
/// dropped, with a later generation (`State::retired`). The changes of each
/// need nothing.
fn current(st: &State, change: &RowChange) -> bool {
    st.catalog.table(&change.table).is_some_and(|t| t.generation == change.generation)
}

impl Database {
    /// \[DESIGN\] Rebuilds this database from `log`, then logs to it, as the
    /// module's documentation says. The engines, index methods and functions
    /// the log's definitions name must be registered first.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database already holds a schema. The errors of
    /// reading the log (SQLCODE -916 for a malformed record), of replaying
    /// a definition, or of an engine applying a change.
    pub fn recover(&self, log: Arc<dyn Log>) -> Result<RecoveryReport> {
        if !self.snapshot()?.catalog.tables().is_empty() {
            return Err(SqlError::new(Code::Api, "[DESIGN] recovery rebuilds a database from its log, so it must begin with no schema"));
        }
        let (report, _) = self.replay(&mut log.read_from(Lsn(0)), Definitions::All)?;
        self.change(State::rebuild_indexes)?;
        self.snapshot()?.prune_counters()?;
        self.set_log(log)?;
        self.apply_settings()?;
        Ok(report)
    }

    /// \[DESIGN\] The one replay of the database (RULES.md D57). It applies
    /// `records` in position order, each a position and the bytes a `Log`
    /// holds there, opaque to whoever reads them. It runs analysis, replays
    /// definitions as `definitions` says, then undoes and redoes, and moves
    /// the counters past the ids and timestamps read. It gives what it did
    /// and the rows it read changes of.
    ///
    /// Recovery is this replay of its log, from a checkpoint's start or the
    /// log's. A standby runs it too, so a kind of record recovery handles
    /// needs nothing more. Each kind is matched without a wildcard, in
    /// `replay_record`, `replay_definition` and `Analysis::note`, so a new
    /// kind does not compile until it is replayed.
    pub(super) fn replay(
        &self,
        records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>,
        definitions: Definitions,
    ) -> Result<(RecoveryReport, Touched)> {
        let (encodings, types) = self.openers()?;
        let mut opened = records.map(|read| read.and_then(|(lsn, bytes)| Ok((lsn, crate::log::sealed::open(&bytes, &encodings, &types)?))));
        self.replay_records(&mut opened, definitions)
    }

    /// What opens a log's records. That is the database's encodings, for
    /// sealed ones (`log/sealed.rs`), and its types.
    pub(super) fn openers(&self) -> Result<(Arc<Encodings>, TypeRegistry)> {
        let st = self.snapshot()?;
        Ok((Arc::clone(&st.encodings), st.types.clone()))
    }

    /// `replay`, of records already opened.
    pub(super) fn replay_records(
        &self,
        records: &mut dyn Iterator<Item = Result<(Lsn, Record)>>,
        definitions: Definitions,
    ) -> Result<(RecoveryReport, Touched)> {
        let mut report = RecoveryReport::default();
        let mut analysis = Analysis::default();
        let mut changes = Touched::new(self.snapshot()?.list_space());
        let mut replaying = Replaying { definitions, pending: HashMap::new(), lobs: HashMap::new() };
        let types = self.snapshot()?.types.clone();
        for read in records {
            let (lsn, record) = read?;
            report.records = report.records.saturating_add(1);
            analysis.note(lsn, &record);
            for change in self.replay_record(lsn, record, &mut replaying, &mut report)? {
                changes.push(change, &mut encode_change)?;
            }
        }
        // [EXTENSION] The groups of loads still open as a table was stored are
        // kept or dropped first (RULES.md D533).
        self.settle_loads(&analysis)?;
        changes.visit_newest(&|record| decode_change(record, &types), &mut |change| {
            if !analysis.stands(change) && self.undo(change, &analysis)? {
                report.undone = report.undone.saturating_add(1);
            }
            Ok(())
        })?;
        changes.visit(&|record| decode_change(record, &types), &mut |change| {
            if analysis.stands(change) && self.redo(change, &analysis)? {
                report.redone = report.redone.saturating_add(1);
            }
            Ok(())
        })?;
        // The large objects no row names now are freed. They are those of
        // transactions that did not commit, or of versions replaced
        // (RULES.md D79).
        for storage in self.snapshot()?.storage.values() {
            storage.recovered()?;
        }
        let committed = u64::try_from(analysis.committed.len()).unwrap_or(u64::MAX);
        report.committed = committed;
        report.not_committed = u64::try_from(analysis.transactions.len()).unwrap_or(u64::MAX).saturating_sub(committed);
        let st = self.snapshot()?;
        st.tx.advance_past(analysis.highest, analysis.wall);
        // [DESIGN] RULES.md D920. The maintenance pass collects the garbage
        // the replay left.
        st.note_replayed();
        Ok((report, changes))
    }

    /// Replays the record `record`. A definition made outside a transaction
    /// is replayed at once, and one a transaction made at its commit record,
    /// if `replaying` says so. Returns its row changes, kept for undo and
    /// redo. \[EXTENSION\] Rows inserted together give one change each
    /// (RULES.md D530).
    fn replay_record(&self, lsn: Lsn, record: Record, replaying: &mut Replaying, report: &mut RecoveryReport) -> Result<Vec<RowChange>> {
        let tx = record.tx;
        let one = |table, generation, row, before, after| RowChange { lsn, tx, table, generation, row, before, after, group: None };
        let change = |table, generation, row, before, after| Some(one(table, generation, row, before, after));
        Ok(Vec::from_iter(match record.change {
            Change::Insert { table, generation, row, after } => change(table, generation, row, None, Some(after)),
            Change::InsertRows { table, generation, rows } => {
                return Ok(rows.into_iter().map(|(row, after)| one(table.clone(), generation, row, None, Some(after))).collect());
            }
            Change::GroupLoaded(g) => Some(groups::change((lsn, tx), g)),
            Change::Update { table, generation, row, before, after } => change(table, generation, row, Some(before), Some(after)),
            Change::Delete { table, generation, row, before } => change(table, generation, row, Some(before), None),
            definition @ (Change::Schema { .. }
            | Change::CreateIndex { .. }
            | Change::DropIndex { .. }
            | Change::AlterIndex { .. }
            | Change::Setting { .. }
            | Change::User { .. }
            | Change::Owner { .. }
            | Change::RoleCreator { .. }
            | Change::UserLimits { .. }
            | Change::Sequence { .. }
            | Change::Reconfiguration { .. }) => {
                self.definition_at((lsn, tx), definition, replaying, report)?;
                None
            }
            definition @ (Change::Drop { .. } | Change::AlterTable { .. } | Change::Defined { .. } | Change::Spatial(_)) => {
                replaying.pending.entry(tx).or_default().push((lsn, definition));
                None
            }
            Change::Commit { .. } => {
                self.committed((lsn, tx), replaying, report)?;
                None
            }
            Change::Abort => {
                replaying.pending.remove(&tx);
                replaying.lobs.remove(&tx);
                None
            }
            kept @ (Change::Stale { .. } | Change::LobStale { .. } | Change::LobPut { .. }) => {
                self.kept_at((lsn, tx), kept, replaying)?;
                None
            }
            Change::StatementUndone { from } => {
                replaying.cancel(tx, from);
                None
            }
            Change::Checkpoint | Change::RestorePoint { .. } => None,
        }))
    }

    /// [ISO/IEC 9075:1992 §20.1 GR6b ii] Makes the definitions `tx` made,
    /// committed at `lsn`, if they are replayed. Then replays its large
    /// objects (`kept_at`).
    fn committed(&self, (lsn, tx): (Lsn, TxId), replaying: &mut Replaying, report: &mut RecoveryReport) -> Result<()> {
        let made = replaying.pending.remove(&tx).unwrap_or_default();
        if replaying.replays(lsn) {
            for (_, definition) in &made {
                self.replay_definition(definition)?;
                report.definitions = report.definitions.saturating_add(1);
            }
        }
        for (at, kept) in replaying.lobs.remove(&tx).unwrap_or_default() {
            self.replay_kept(at, kept, &replaying.definitions)?;
        }
        Ok(())
    }

    /// The definition `definition`, logged at `lsn` by `tx`, made now if it
    /// is replayed. A session's `<schema definition>` is part of its
    /// transaction, so it is made as that commits [ISO/IEC 9075:1992 §20.1
    /// GR6b ii].
    fn definition_at(
        &self,
        (lsn, tx): (Lsn, TxId),
        definition: Change,
        replaying: &mut Replaying,
        report: &mut RecoveryReport,
    ) -> Result<()> {
        if tx != NO_TRANSACTION && matches!(definition, Change::Schema { .. }) {
            replaying.pending.entry(tx).or_default().push((lsn, definition));
        } else if replaying.replays(lsn) {
            self.replay_definition(&definition)?;
            report.definitions = report.definitions.saturating_add(1);
        }
        Ok(())
    }

    /// Makes the definition `change` again, as it was first made, without
    /// logging it. It is recorded among the definitions.
    pub(super) fn replay_definition(&self, change: &Change) -> Result<()> {
        self.change(|st| {
            match change {
                Change::Schema { sql, owner, engines, now, epochs, typed } => {
                    let _typed = crate::binder::making_typed(*typed);
                    st.reschema((sql, owner, *now), engines, None, epochs)?.discard();
                }
                Change::CreateIndex { name, table, columns, method, options, expressions } => {
                    let spec = IndexSpec {
                        name: name.clone(),
                        table: table.clone(),
                        columns: columns.clone(),
                        method: method.clone(),
                        options: options.clone(),
                        nulls: false,
                        expressions: expressions.clone(),
                    };
                    st.create_index(&spec)?;
                }
                Change::AlterIndex { name, options } => st.replay_index_options(name, options.clone())?,
                Change::DropIndex { name } => st.drop_index(name)?,
                // Set as it was. An engine registered later is found as the
                // setting is used, and a plug-in's setting is kept until it is
                // declared.
                Change::Setting { name, value } => st.settings.set(name, value.as_ref())?,
                Change::User { name, verifier } => st.users.replay_user(name, verifier.clone()),
                Change::Owner { name } => st.users.replay_owner(name),
                Change::RoleCreator { name, allowed } => st.users.replay_creator(name, *allowed),
                Change::UserLimits { name, limits } => st.users.replay_limits(name, *limits),
                // It is the group's, not the database's, and the replica knows it.
                Change::Reconfiguration { .. } => {}
                // [DESIGN] RULES.md D62. Its counter goes on from there.
                Change::Sequence { name, epoch, resume } => st.sequences.replay(name, *epoch, *resume)?,
                Change::Drop { .. } | Change::AlterTable { .. } | Change::Defined { .. } | Change::Spatial(_) => {
                    st.apply_change(change, None)?.discard();
                }
                Change::Insert { .. }
                | Change::InsertRows { .. }
                | Change::GroupLoaded(_)
                | Change::Update { .. }
                | Change::Delete { .. }
                | Change::Commit { .. }
                | Change::Abort
                | Change::Checkpoint
                | Change::RestorePoint { .. }
                | Change::Stale { .. }
                | Change::LobPut { .. }
                | Change::LobStale { .. }
                | Change::StatementUndone { .. } => return Err(SqlError::new(Code::Corrupt, "[DESIGN] a definition is a row change")),
            }
            Ok(())
        })
    }

    /// Redoes `change`, which stands, and says whether it did. It redoes it
    /// if its table's engine is recovered from the log and its pages lack
    /// it or hold it unstamped. It redoes it too if the engine makes its own
    /// writes durable but may not have been told it committed.
    fn redo(&self, change: &RowChange, analysis: &Analysis) -> Result<bool> {
        let st = self.snapshot()?;
        if !current(&st, change) {
            return Ok(false);
        }
        let storage = st.storage_of(&change.table)?;
        let durable = storage.durable_through();
        let committed_late = analysis.committed.get(&change.tx).is_some_and(|&at| at >= durable);
        let lacks = match storage.capabilities().persistence {
            Persistence::Logged => change.lsn >= durable || committed_late,
            // Its commit may have been in doubt, never told the engine.
            Persistence::Forced => true,
            Persistence::External | Persistence::None => false,
        };
        if let Some((_, extent)) = change.group.as_ref().filter(|_| lacks) {
            storage.loading().map_or(Ok(()), |l| l.redo_group(change.row, extent))?;
        } else if lacks {
            storage.apply(change.row, change.after.clone())?;
        }
        Ok(lacks)
    }

    /// Undoes `change`, which does not stand, if its table's engine may hold
    /// it without its undo. Says whether it did.
    fn undo(&self, change: &RowChange, analysis: &Analysis) -> Result<bool> {
        let st = self.snapshot()?;
        if !current(&st, change) {
            return Ok(false);
        }
        let storage = st.storage_of(&change.table)?;
        let undone_at = analysis.undone_at(change);
        let holds = match storage.capabilities().persistence {
            Persistence::Forced => undone_at.is_none(),
            Persistence::Logged => undone_at.is_none_or(|at| at >= storage.durable_through()),
            Persistence::External | Persistence::None => false,
        };
        // A load's group is redone only if it stands, so never undone.
        if holds && change.group.is_none() {
            storage.apply(change.row, change.before.clone())?;
        }
        Ok(holds)
    }
}

impl State {
    /// Rebuilds every index from its table's rows.
    pub(super) fn rebuild_indexes(&mut self) -> Result<()> {
        self.rebuild_indexes_where(|_| true)
    }

    /// Rebuilds from its table's rows every index `chosen` chooses.
    pub(super) fn rebuild_indexes_where(&mut self, chosen: impl Fn(&IndexDesc) -> bool) -> Result<()> {
        let indexes: Vec<IndexDesc> = self
            .catalog
            .tables()
            .into_iter()
            .flat_map(|t| self.catalog.indexes(&t.name).into_iter().cloned().collect::<Vec<_>>())
            .filter(|ix| chosen(ix))
            .collect();
        for ix in indexes {
            let method =
                self.methods.get(&ix.method).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no index method {}", ix.method)))?;
            let found = self.catalog.table(&ix.table).and_then(|t| ix.key_types(t).map(|types| (t, types)));
            let (table, types) =
                found.ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] index {} is on a column its table lacks", ix.name)))?;
            // Made as CREATE INDEX made it, its options and its table's
            // read again (RULES.md D41).
            let index = method.create_on(&types, (table, &ix))?;
            self.load_index(&*index, &ix, Timestamp::MAX)?;
            self.indexes.insert(ix.name.clone(), Arc::from(index));
        }
        Ok(())
    }

    /// Makes every index `kept` chooses hold one entry for each row recovery
    /// touched, under its key now, and none under any other key its images
    /// had. An index reopened as a checkpoint left it holds the entries of
    /// versions undone, redone or folded into one, and this mends it. Rows
    /// not touched keep their entries. There are two passes over the
    /// changes, read a segment at a time. The first takes back every entry
    /// of a row under the keys of a change's images. That takes back its key
    /// now too, because a row recovery touched is as one of its images left
    /// it. The second makes its entry under its key now, once.
    pub(super) fn mend_indexes(&self, touched: &mut Touched, kept: impl Fn(&IndexDesc) -> bool) -> Result<()> {
        let types = self.types.clone();
        touched.visit(&|record| decode_change(record, &types), &mut |change| self.take_back_images(change, &kept))?;
        touched.visit(&|record| decode_change(record, &types), &mut |change| self.restore_entry(change, &kept))
    }

    /// Takes back every entry of the row `change` touched under the keys
    /// of its images, in each index `kept` chooses.
    fn take_back_images(&self, change: &RowChange, kept: &impl Fn(&IndexDesc) -> bool) -> Result<()> {
        if let Some((_, extent)) = &change.group {
            return self.take_back_group(change, extent, kept);
        }
        // A dropped table has no indexes left to mend (`Database::redo`).
        for (ix, partition) in self.table_indexes(&change.table).into_iter().filter(|(ix, _)| kept(ix)) {
            let (index, id) = (self.index_of(&ix.name)?, Self::entry_id(partition, change.row)?);
            for key in change.before.iter().chain(&change.after).filter_map(|r| ix.entry_of(r)) {
                take_back(&**index, &key, id)?;
            }
        }
        Ok(())
    }

    /// Makes the entry of the row `change` touched under its key now, in
    /// each index `kept` chooses, unless there.
    fn restore_entry(&self, change: &RowChange, kept: &impl Fn(&IndexDesc) -> bool) -> Result<()> {
        if self.catalog.table(&change.table).is_none() {
            return Ok(());
        }
        if let Some((last, _)) = &change.group {
            return self.restore_group(change, *last, kept);
        }
        let Some(now) = self.storage_of(&change.table)?.get(NO_TRANSACTION, change.row)? else { return Ok(()) };
        for (ix, partition) in self.table_indexes(&change.table).into_iter().filter(|(ix, _)| kept(ix)) {
            let (index, id) = (self.index_of(&ix.name)?, Self::entry_id(partition, change.row)?);
            if let Some(key) = ix.entry_of(&now).filter(|k| index.rows(k).is_ok_and(|ids| !ids.contains(&id))) {
                index.insert(key, id)?;
            }
        }
        Ok(())
    }

    /// Adds to `index` an entry for each version of each row of `ix`'s table
    /// that readers may still see, keyed as `ix` says. Keys the index does
    /// not hold are left out (`IndexDesc::holds`). Writers may add to the
    /// index meanwhile (`Index::load_beside_writers`).
    pub(super) fn fill_index(&self, index: &dyn Index, ix: &IndexDesc, as_of: Timestamp) -> Result<()> {
        index.load_beside_writers(&mut self.entries_for(ix, as_of)?, (&self.work, self.load_area()))
    }

    /// As `fill_index`, into `index`, a new index that nothing else reads or
    /// writes meanwhile, so it is loaded whole (`Index::load`).
    pub(super) fn load_index(&self, index: &dyn Index, ix: &IndexDesc, as_of: Timestamp) -> Result<()> {
        index.load(&mut self.entries_for(ix, as_of)?, (&self.work, self.load_area()))
    }

    /// MEMORY.WORK_BYTES in batches of SPILL.BATCH_BYTES, for a load.
    pub(super) fn load_area(&self) -> Area {
        use crate::settings::{MEMORY_WORK_BYTES, SPILL_BATCH_BYTES, batch_bytes, held_bytes};
        Area::new(held_bytes(self.settings.get(MEMORY_WORK_BYTES)), batch_bytes(self.settings.get(SPILL_BATCH_BYTES)))
    }

    /// The entries the index `ix` holds, of each version readers may still
    /// see. Keys the index does not hold are left out (`IndexDesc::holds`).
    fn entries_for<'a>(&self, ix: &'a IndexDesc, as_of: Timestamp) -> Result<impl Iterator<Item = Result<(Key, RowId)>> + 'a> {
        // [EXTENSION] A global index holds its table's partitions' versions
        // (RULES.md D157).
        let versions = if crate::catalog::is_global_index(&ix.name) {
            self.global_versions(ix, as_of)?
        } else {
            // [DESIGN] RULES.md D443. No version it counts shares an entry.
            // With no snapshot given, the table's writers are kept out, and
            // every commit through the latest commit timestamp is counted.
            // A later commit's timestamp is compared with that, never with an
            // id, because ids run ahead of timestamps (D844).
            let through = if as_of == Timestamp::MAX { self.tx.latest_commit() } else { as_of };
            self.lock_of(&ix.table)?.filled(&ix.name, through);
            Arc::clone(self.storage_of(&ix.table)?).versions(self.tx.horizon(), as_of, &ix.reads())
        };
        Ok(versions.filter_map(move |read| {
            let keyed = read.and_then(|(id, row)| {
                let key = ix
                    .key_of(&row)
                    .ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] a row of {} is shorter than an index", ix.table)))?;
                Ok((key, id))
            });
            match keyed {
                Ok((key, id)) => ix.holds(&key).then_some(Ok((key, id))),
                Err(e) => Some(Err(e)),
            }
        }))
    }
}

#[cfg(test)]
mod tests;
