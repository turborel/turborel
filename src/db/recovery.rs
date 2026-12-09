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
mod branches;
mod changes;
mod groups;
mod mend;
mod redo;
mod report;
mod stale;

use std::collections::HashMap;
use std::sync::Arc;

use analysis::Analysis;
pub(super) use changes::Touched;
use changes::{Changes, RowChange, encode_change};
pub use report::{MethodMended, OpenPhases, RecoveryReport};

use super::indexes::IndexSpec;
use super::{Database, State};
use crate::catalog::IndexDesc;
use crate::disk::encoding::Encodings;
use crate::error::{Code, Result, SqlError};
use crate::index::{Index, Key, LoadKind};
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn};
use crate::spill::Area;
use crate::storage::RowId;
use crate::txn::Timestamp;
use crate::txn::{NO_TRANSACTION, TxId};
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
    /// The stale entries of indexes whose structure the log holds, taken
    /// back once every record is replayed (`recovery/stale.rs`).
    deferred: Vec<(String, RowId, Key)>,
    /// \[EXTENSION\] The anchor's branches prepared and not yet ended, by
    /// transaction, with their names and other ranges, whose commits are
    /// their transactions' decisions (RULES.md D3777).
    anchors: HashMap<TxId, (Vec<u8>, Vec<u64>)>,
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

/// The most entries of one row under one key mending takes back.
const MOST_ENTRIES: usize = 1_024;

/// Takes back every entry of `row` under `key` in `index`. It is looked up
/// first, as most entries taken back are not held, and a removal latches
/// its page for writing, which marks the page to be written back even when
/// nothing in it changes. One held is taken back by the index's own taking
/// back if it has one (`Index::remove_every`), else by a look up before
/// each removal.
///
/// # Errors
///
/// The index's. SQLCODE -910 if it still holds the row at the bound.
fn take_back(index: &dyn Index, key: &Key, row: RowId) -> Result<()> {
    if !index.holds(key, row)? || index.remove_every(key, row)?.is_some() {
        return Ok(());
    }
    for _ in 0..MOST_ENTRIES {
        if !index.holds(key, row)? {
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
        self.keep_branches_again()?;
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
        // Only an image names a capture. A follower's capture is of records
        // replayed, not of its own checkpoint records, so none is known.
        let captured = match definitions {
            Definitions::From(at) => Some(at),
            Definitions::All | Definitions::Following(_) => None,
        };
        // [DESIGN] RULES.md D1502. A following database keeps the versions
        // replay replaces, stamped as the primary committed them.
        let keeping = matches!(definitions, Definitions::Following(_));
        let mut analysis = Analysis::captured_at(captured);
        let mut changes = Changes::new(self.snapshot()?.list_space());
        let mut replaying =
            Replaying { definitions, pending: HashMap::new(), lobs: HashMap::new(), deferred: Vec::new(), anchors: HashMap::new() };
        for read in records {
            let (lsn, record) = read?;
            report.records = report.records.saturating_add(1);
            analysis.note(lsn, &record);
            for change in self.replay_record(lsn, record, &mut replaying, &mut report)? {
                changes.push(change, &mut encode_change)?;
            }
        }
        self.take_back_deferred(std::mem::take(&mut replaying.deferred))?;
        // [EXTENSION] The groups of loads still open as a table was stored are
        // kept or dropped first (RULES.md D533).
        self.settle_loads(&analysis)?;
        let touched = self.undone_and_redone(&mut changes, (&analysis, keeping), &mut report)?;
        // [EXTENSION] RULES.md D3776, D3780. The branches left prepared are noted, with their definitions, to be kept again.
        let open = analysis.open_branches();
        let defined = open.iter().filter_map(|(tx, ..)| Some((*tx, replaying.pending.remove(tx)?.into_iter().map(|(_, c)| c).collect())));
        let defined: HashMap<TxId, Vec<Change>> = defined.collect();
        let left = if open.is_empty() { Vec::new() } else { self.branches_left(&mut changes, &analysis, open, defined)? };
        self.snapshot()?.tx.branches.leave(left);
        self.snapshot()?.tx.branches.saw(analysis.global);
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
        if keeping {
            st.tx.note_ended(analysis.ends());
        }
        // [DESIGN] RULES.md D920. The maintenance pass collects the garbage
        // the replay left.
        st.note_replayed();
        Ok((report, touched))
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
            other @ (Change::Schema { .. }
            | Change::CreateIndex { .. }
            | Change::DropIndex { .. }
            | Change::AlterIndex { .. }
            | Change::Setting { .. }
            | Change::User { .. }
            | Change::Owner { .. }
            | Change::RoleCreator { .. }
            | Change::UserLimits { .. }
            | Change::UserRole { .. }
            | Change::UserSignIn { .. }
            | Change::UserProtected { .. }
            | Change::UserStatementLog { .. }
            | Change::StatementLogged(_)
            | Change::Sequence { .. }
            | Change::Reconfiguration { .. }
            | Change::Trained { .. }
            | Change::Linked { .. }
            | Change::Ranged(_)
            | Change::Drop { .. }
            | Change::AlterTable { .. }
            | Change::Defined { .. }
            | Change::Spatial(_)
            | Change::Commit { .. }
            | Change::Abort { .. }
            | Change::Prepared { .. }
            | Change::Forgotten { .. }
            | Change::Stale { .. }
            | Change::LobStale { .. }
            | Change::LobPut { .. }
            | Change::StatementUndone { .. }
            | Change::Checkpoint
            | Change::RestorePoint { .. }
            | Change::RangeRestored { .. }) => {
                self.replay_other((lsn, tx), other, replaying, report)?;
                None
            }
        }))
    }

    /// Replays the record `change` of no row change, logged at `lsn` by
    /// `tx`. A definition is made or kept for its commit, a commit makes
    /// what its transaction kept, an abort forgets it, and a statement
    /// undone cancels its changes.
    fn replay_other(&self, (lsn, tx): (Lsn, TxId), change: Change, replaying: &mut Replaying, report: &mut RecoveryReport) -> Result<()> {
        match change {
            definition @ (Change::Schema { .. }
            | Change::CreateIndex { .. }
            | Change::DropIndex { .. }
            | Change::AlterIndex { .. }
            | Change::Setting { .. }
            | Change::User { .. }
            | Change::Owner { .. }
            | Change::RoleCreator { .. }
            | Change::UserLimits { .. }
            | Change::UserRole { .. }
            | Change::UserSignIn { .. }
            | Change::UserProtected { .. }
            | Change::UserStatementLog { .. }
            | Change::Sequence { .. }
            | Change::Reconfiguration { .. }
            | Change::Trained { .. }
            | Change::Linked { .. }
            | Change::Ranged(_)) => self.definition_at((lsn, tx), definition, replaying, report)?,
            // [EXTENSION] RULES.md D2985. Taken in unless the image holds it.
            Change::StatementLogged(entry) => {
                let st = self.snapshot()?;
                st.ran.statement_log.replayed(lsn, &entry, st.statement_retention());
            }
            definition @ (Change::Drop { .. } | Change::AlterTable { .. } | Change::Defined { .. } | Change::Spatial(_)) => {
                replaying.pending.entry(tx).or_default().push((lsn, definition));
            }
            Change::Commit { global, .. } => {
                // [EXTENSION] RULES.md D3777. An anchor's commit is its transaction's decision, kept.
                if let Some((name, ranges)) = replaying.anchors.remove(&tx) {
                    self.snapshot()?.tx.branches.decide(&name, global, &ranges);
                }
                self.committed((lsn, tx), replaying, report)?;
            }
            Change::Abort { .. } => {
                replaying.pending.remove(&tx);
                replaying.lobs.remove(&tx);
                replaying.anchors.remove(&tx);
            }
            kept @ (Change::Stale { .. } | Change::LobStale { .. } | Change::LobPut { .. }) => self.kept_at((lsn, tx), kept, replaying)?,
            Change::StatementUndone { from } => replaying.cancel(tx, from),
            // [EXTENSION] RULES.md D3776. Noted by analysis, and kept again once the log is read (`recovery/branches.rs`).
            Change::Prepared { name, ranges, .. } if !ranges.is_empty() => drop(replaying.anchors.insert(tx, (name, ranges))),
            Change::Forgotten { name } => self.snapshot()?.tx.branches.forget(&name),
            Change::Prepared { .. } | Change::Checkpoint | Change::RestorePoint { .. } | Change::RangeRestored { .. } => {}
            Change::Insert { .. } | Change::InsertRows { .. } | Change::GroupLoaded(_) | Change::Update { .. } | Change::Delete { .. } => {
                return Err(SqlError::new(Code::Corrupt, "[DESIGN] a row change is replayed as one"));
            }
        }
        Ok(())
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
            self.replay_kept(at, kept, replaying)?;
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
            // [DESIGN] RULES.md D1584. Applied from the state as it stands,
            // as no definition changes.
            if let Change::Linked { index, first, deltas } = &definition {
                self.apply_linked(index, (*first, deltas), lsn)?;
            } else {
                self.replay_definition(&definition)?;
            }
            report.definitions = report.definitions.saturating_add(1);
        }
        Ok(())
    }

    /// Makes the definition `change` again, as it was first made, without
    /// logging it. It is recorded among the definitions.
    pub(super) fn replay_definition(&self, change: &Change) -> Result<()> {
        self.change(|st| {
            st.give_tags(change);
            match change {
                Change::Schema { sql, owner, engines, now, epochs, typed, numbered, .. } => {
                    let _typed = crate::binder::making_typed(*typed);
                    st.reschema((sql, owner, *now), engines, None, &mut super::sequences::Epochs::logged(epochs, *numbered))?.discard();
                }
                Change::CreateIndex { .. } => replayed_index(change).map_or(Ok(()), |spec| st.replay_index(&spec))?,
                Change::AlterIndex { name, options } => st.replay_index_options(name, options.clone())?,
                Change::DropIndex { name } => st.drop_index(name)?,
                // Set as it was. An engine registered later is found as the
                // setting is used, and a plug-in's setting is kept until it is
                // declared. A node's is left as the node gives it (D4104).
                Change::Setting { name, value } => st.settings.replayed(name, value.as_ref())?,
                Change::User { name, verifier, made } => st.user_replayed(name, verifier.clone(), made),
                Change::Owner { name } => st.owner_replayed(name),
                Change::RoleCreator { name, allowed } => st.users.replay_creator(name, *allowed),
                Change::UserLimits { name, limits } => st.users.replay_limits(name, *limits),
                Change::UserRole { name, role } => st.users.replay_default_role(name, role.as_deref()),
                Change::UserSignIn { name, sign_in } => st.users.replay_sign_in(name, Some(*sign_in)),
                Change::UserProtected { name, protected } => st.users.replay_protected(name, *protected),
                Change::UserStatementLog { name, on } => st.users.replay_statement_log(name, *on),
                // It is the group's, not the database's, and the replica knows it.
                Change::Reconfiguration { .. } => {}
                // [DESIGN] RULES.md D1580. Its lists made anew of what it trained.
                Change::Trained { index, state } => st.train_index(index, state)?,
                // [DESIGN] RULES.md D1584. Its structure changed as its
                // primary's copy changed, whether it took the run or waits
                // for the whole index.
                Change::Linked { index, first, deltas } => st.index_of(index)?.apply_linked(*first, deltas).map(|_| ())?,
                // [DESIGN] RULES.md D62. Its counter goes on from there.
                Change::Sequence { name, epoch, resume } => st.sequences.replay(name, *epoch, *resume)?,
                Change::Drop { .. } | Change::AlterTable { .. } | Change::Defined { .. } | Change::Spatial(_) => {
                    let (dropped, renewed) = st.apply_renewing(change, None)?;
                    dropped.discard();
                    // [DESIGN] RULES.md D4317. Its primary's run of each
                    // index made anew is awaited.
                    st.follow_renewed(&renewed);
                }
                // [EXTENSION] RULES.md D4190, D3791.
                Change::Ranged(ranged) => st.replay_ranged(ranged)?,
                Change::Insert { .. }
                | Change::InsertRows { .. }
                | Change::GroupLoaded(_)
                | Change::Update { .. }
                | Change::Delete { .. }
                | Change::Commit { .. }
                | Change::Abort { .. }
                | Change::Prepared { .. }
                | Change::Forgotten { .. }
                | Change::Checkpoint
                | Change::RestorePoint { .. }
                | Change::RangeRestored { .. }
                | Change::StatementLogged(_)
                | Change::Stale { .. }
                | Change::LobPut { .. }
                | Change::LobStale { .. }
                | Change::StatementUndone { .. } => return Err(SqlError::new(Code::Corrupt, "[DESIGN] a definition is a row change")),
            }
            Ok(())
        })
    }
}

impl State {
    /// Rebuilds every index from its table's rows.
    pub(super) fn rebuild_indexes(&mut self) -> Result<()> {
        self.rebuild_indexes_where(|_| true)
    }

    /// Rebuilds from its table's rows every index `chosen` chooses, each
    /// loaded whole.
    pub(super) fn rebuild_indexes_where(&mut self, chosen: impl Fn(&IndexDesc) -> bool) -> Result<()> {
        self.rebuild_indexes_as(chosen, LoadKind::Whole)
    }

    /// Rebuilds from its table's rows every index `chosen` chooses, each
    /// filled as a load of `kind`.
    pub(super) fn rebuild_indexes_as(&mut self, chosen: impl Fn(&IndexDesc) -> bool, kind: LoadKind) -> Result<()> {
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
            let index: Arc<dyn Index> = Arc::from(method.create_on(&types, (table, &ix))?);
            // [DESIGN] RULES.md D1580. Following, it trains nothing, and what
            // the log holds of it it keeps.
            index.follow(self.holding());
            self.fill_by_parts(&index, &ix, (Timestamp::MAX, kind))?;
            if let Some(state) = self.indexes.get(&ix.name).and_then(|old| old.carried()) {
                index.train_as(&state)?;
            }
            self.indexes.insert(ix.name.clone(), index);
        }
        Ok(())
    }

    /// Adds to `index` an entry for each version of each row of `ix`'s table
    /// that readers may still see, keyed as `ix` says, by morsels on the
    /// database's workers (`db/fill.rs`). Keys the index does not hold are
    /// left out (`IndexDesc::holds`). Writers may add to the index
    /// meanwhile (`Index::load_beside_writers`).
    pub(super) fn fill_index(&self, index: &Arc<dyn Index>, ix: &IndexDesc, as_of: Timestamp) -> Result<()> {
        self.fill_by_parts(index, ix, (as_of, LoadKind::BesideWriters))
    }

    /// As `fill_index`, into `index`, a new index that nothing else reads or
    /// writes meanwhile, so it is loaded whole (`Index::load`).
    pub(super) fn load_index(&self, index: &Arc<dyn Index>, ix: &IndexDesc, as_of: Timestamp) -> Result<()> {
        self.fill_by_parts(index, ix, (as_of, LoadKind::Whole))
    }

    /// MEMORY.WORK_BYTES in batches of SPILL.BATCH_BYTES, for a load.
    pub(super) fn load_area(&self) -> Area {
        use crate::settings::{MEMORY_WORK_BYTES, SPILL_BATCH_BYTES, batch_bytes, held_bytes};
        Area::new(held_bytes(self.settings.get(MEMORY_WORK_BYTES)), batch_bytes(self.settings.get(SPILL_BATCH_BYTES)))
    }
}

/// The index `change` makes, if it is a record of an index made.
fn replayed_index(change: &Change) -> Option<IndexSpec> {
    let Change::CreateIndex { name, table, columns, method, options, expressions } = change else { return None };
    Some(IndexSpec {
        name: name.clone(),
        table: table.clone(),
        columns: columns.clone(),
        method: method.clone(),
        options: options.clone(),
        nulls: false,
        expressions: expressions.clone(),
    })
}

#[cfg(test)]
mod tests;
