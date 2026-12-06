//! \[EXTENSION\] Rows inserted together (RULES.md D530). The rows of an
//! INSERT, of a query or of many rows of values, and of a bulk copy, are
//! put in their table a batch at a time. The table's lock is taken once.
//! Each batch's rows go to its storage, then to the log as one record
//! (`log/record/batch.rs`), then to each index, in the rows' order. So each
//! index is as inserting them one at a time leaves it, in its entries, its
//! pages and the estimates read from them.
//!
//! Each row is undone as `insert_row`'s is, by its own undo entry and those
//! of its index entries. It is redone from the record as an insert of its
//! own. So what a statement does, and what a crash keeps of it, is as if
//! its rows were inserted one at a time. Where that would not hold, rows go
//! in one at a time. That is so for a partition or a partitioned table, for
//! a table whose rows are sealed, and for a row holding a large object.
//!
//! A batch's rows are read where the statement holds them, never copied
//! for it (RULES.md D531). Its storage encodes each as it is held, and its
//! log record is made from them. Each index's keys are made once, and both
//! inserted and kept for undo, with one undo entry an index a batch. What
//! every batch needs, the table's storage, its indexes and its checks, is
//! found once a statement.
//!
//! A batch's rows all go to the table before any goes to an index, so the
//! leaf the table wrote each row into is kept beside its id, and noted
//! again just before its entries are added. Each entry's hint is then its
//! row's leaf, as an entry of a row inserted alone has (RULES.md D500,
//! D3715). The thread keeps a few notes only, which a batch's later rows
//! would push out.

use std::sync::Arc;

use super::super::integrity::{Effects, RowsChecked};
use crate::catalog::{ConstraintDesc, ConstraintKind, IndexDesc, QualifiedName, TableDesc};
use crate::db::State;
use crate::engine::tree::hints;
use crate::error::{Code, Result, SqlError};
use crate::exec::HeldRows;
use crate::exec::progress::LOAD;
use crate::index::{Index, Key};
use crate::log::record::{group_record_head, insert_rows_record};
use crate::params::Load;
use crate::physical::Telling;
use crate::spill::row_bytes;
use crate::storage::lanes::Records;
use crate::storage::{Loaded, Row, RowId, TableStorage};
use crate::txn::{Txn, Undo, UndoEntry, Wrote};
use crate::value::{DataType, Value};

/// \[DESIGN\] The rows a batch holds at most. They are enough that the
/// costs of a batch are shared by many rows, and few enough that its keys
/// are held in memory once at most.
const BATCH_ROWS: usize = 4096;
/// \[DESIGN\] The bytes of rows one record holds, about, at most. So a
/// record stays well within a log segment and a replay holds little.
const RECORD_BYTES: usize = 1 << 20;

pub(super) mod keyed;
pub(super) mod load;
mod spanning;

/// An index the rows of a table go to, and where its entries are.
struct Indexed {
    /// The index's descriptor.
    desc: IndexDesc,
    /// The partition whose entries it holds, if it is a partition's.
    partition: Option<u64>,
    /// The index itself.
    index: Arc<dyn Index>,
    /// Whether a load holds its entries back, to build it whole as it ends
    /// (RULES.md D532).
    held: bool,
}

/// What each batch of one statement's rows of a table needs, found once.
pub(in crate::db) struct Together<'s> {
    /// The table.
    table: &'s QualifiedName,
    /// Its storage.
    storage: Arc<dyn TableStorage>,
    /// How its engine undoes. With `Undo::Log` it cannot undo its own
    /// changes, so each row inserted takes an undo entry of its own.
    undo: Undo,
    /// Whether its changes are logged.
    logs: bool,
    /// The indexes its rows go to.
    indexes: Vec<Indexed>,
    /// The rows of a group, if a load writes its rows straight as frozen
    /// groups (RULES.md D533).
    grouped: Option<usize>,
    /// Whether the table qualifies for extents, so a load goes to groups
    /// by default (RULES.md D1147). It has no index, no constraint but NOT
    /// NULL and CHECKs that read no other table, and no large object
    /// column. A load by column also takes one of keys and indexes (D1235).
    /// A trigger's table loads none at all.
    qualifies: bool,
    /// Whether its rows are inserted together (`State::inserts_together`).
    batched: bool,
    /// \[EXTENSION\] What makes its rows' keys, if it spans the ranges of
    /// a database told its range's bounds (RULES.md D3775).
    span: Option<crate::span::keys::Keyed>,
}

/// The rows of a batch gone in.
pub(in crate::db) struct Gone {
    /// Their ids, in order.
    pub(in crate::db) ids: Vec<RowId>,
    /// For each, whether its key was its key's only entry in every unique
    /// index.
    pub(in crate::db) alone: Vec<bool>,
}

impl State {
    /// Whether rows of `table` are inserted together. They are if it is no
    /// partition and not partitioned, and its rows are not sealed.
    ///
    /// # Errors
    ///
    /// As `seal_of` fails.
    pub(crate) fn inserts_together(&self, table: &QualifiedName) -> Result<bool> {
        let p = self.catalog.partitioning();
        let whole = p.is_empty() || (!p.is_partitioned(table) && p.ancestors(table).is_empty());
        Ok(whole && self.seal_of(table)?.is_none())
    }

    /// What the batches of `table` need, for a statement. That is its
    /// storage, how it logs and undoes, and its indexes, each found once.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one of its indexes does not exist; else as
    /// `storage_of`, `capabilities` and `inserts_together` fail.
    pub(in crate::db) fn together<'s>(&self, table: &'s QualifiedName) -> Result<Together<'s>> {
        let caps = self.capabilities(table)?;
        let mut indexes = Vec::new();
        for (desc, partition) in self.table_indexes(table) {
            let index = self.indexes.get(&desc.name).map(Arc::clone);
            let index = index.ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] the index {} does not exist", desc.name)))?;
            indexes.push(Indexed { desc: desc.into_owned(), partition, index, held: false });
        }
        let storage = Arc::clone(self.storage_of(table)?);
        let logs = Self::logs_changes(caps.persistence);
        let qualifies = indexes.is_empty() && self.catalog.table(table).is_some_and(qualifies);
        let batched = self.inserts_together(table)?;
        let span = self.catalog.table(table).filter(|_| self.jobs.ranging().spans()).and_then(crate::span::keys::Keyed::of);
        Ok(Together { table, storage, undo: caps.undo, logs, indexes, grouped: None, qualifies, batched, span })
    }

    /// [X3.135-1986 §8.7] Inserts `rows` into the table of `together`, with
    /// their index entries, as `insert_row` inserts each. It returns their
    /// row ids, in order, and whether each was alone in every unique index.
    /// That is noted in `tx` too if `notes`. A row inserted by `insert_row`
    /// is taken as not alone, since `insert_row` notes it itself.
    ///
    /// # Errors
    ///
    /// As `insert_row` fails.
    pub(in crate::db) fn insert_rows(&self, tx: &Txn, together: &Together<'_>, rows: &[Row], notes: bool) -> Result<Gone> {
        let table = together.table;
        for row in rows {
            crate::geometry::registered::check_row(&*self.catalog, table, row)?;
        }
        let one_at_a_time = rows.len() < 2 || rows.iter().flatten().any(Value::needs_keeping) || !together.batched;
        if !one_at_a_time
            && let Some(keyed) = &together.span
            && let Some(gone) = self.insert_spanning(tx, together, (keyed, rows), notes)?
        {
            return Ok(gone);
        }
        if one_at_a_time {
            // What each needs of the table, found once (RULES.md D872).
            let writing = self.writing(table)?;
            let ids = rows.iter().map(|row| self.insert_row_in(tx, &writing, row)).collect::<Result<Vec<_>>>()?;
            return Ok(Gone { alone: vec![false; ids.len()], ids });
        }
        // [DESIGN] RULES.md D1482. A batch is admitted before its rows go to the table.
        self.admit_written(tx, rows.iter().map(|row| u64::try_from(row_bytes(row)).unwrap_or(u64::MAX)).fold(0, u64::saturating_add))?;
        self.prepare_write(tx, table)?;
        // This comes after any wait for a lock, so a checkpoint never waits on a waiter.
        let _gate = self.tx.gate.enter();
        let Stored { ids, leaves } = self.stored_together(tx, together, rows)?;
        self.counted_inserts(table, ids.len());
        let mut alone = vec![true; ids.len()];
        for ix in &together.indexes {
            index_rows(tx, ix, (rows, &ids, &leaves), (notes, &mut alone))?;
        }
        Ok(Gone { ids, alone })
    }

    /// Puts `rows` in the storage of `together`, as a frozen group if a
    /// load writes them so (RULES.md D533), else each with its undo entry
    /// if it takes one. It logs them a record at a time, and returns their
    /// ids, and the leaf each went into if it went to a tree.
    fn stored_together(&self, tx: &Txn, together: &Together<'_>, rows: &[Row]) -> Result<Stored> {
        let table = together.table;
        let loading = together.grouped.and_then(|_| together.storage.loading());
        // [DESIGN] RULES.md D1146. A table of no index takes a group as an
        // extent, and its record is the group's. One with an index logs its
        // rows, as recovery mends its entries from their images.
        let whole = together.indexes.is_empty();
        let grouped = loading.map(|l| l.insert_group(tx.id, rows, whole)).transpose()?.flatten();
        if let Some(Loaded { ids, extent: Some(extent), .. }) = &grouped {
            if together.logs {
                self.log_extent(tx, table, ids, extent)?;
            }
            return Ok(Stored { ids: grouped.map(|g| g.ids).unwrap_or_default(), leaves: Vec::new() });
        }
        let given = grouped.is_some();
        let ids = grouped.map_or_else(|| Vec::with_capacity(rows.len()), |g| g.ids);
        let mut stored = Stored { ids, leaves: Vec::new() };
        let mut from = 0;
        while let Some(rest) = rows.get(from..).filter(|r| !r.is_empty()) {
            let taken = record_rows(rest);
            let part = rest.get(..taken).unwrap_or_default();
            if !given {
                stored_rows(tx, together, part, &mut stored)?;
            }
            if together.logs {
                self.log_rows(tx, table, stored.ids.get(from..from.saturating_add(taken)).unwrap_or_default(), part)?;
            }
            from = from.saturating_add(taken);
        }
        Ok(stored)
    }
}

/// The rows of a batch put in a table's storage.
struct Stored {
    /// Their ids, in order.
    ids: Vec<RowId>,
    /// \[DESIGN\] (RULES.md D3715) The leaf each went into, as its tree
    /// noted it, in order, `hints::NO_LEAF` for one it did not note. None
    /// of rows written as a group, which no leaf holds.
    leaves: Vec<u64>,
}

/// Puts `rows` in the storage of `together`, each with its undo entry if
/// it takes one, and adds their ids to `stored`, with the leaf each went
/// into.
fn stored_rows(tx: &Txn, together: &Together<'_>, rows: &[Row], stored: &mut Stored) -> Result<()> {
    for row in rows {
        let id = together.storage.insert_from(tx.id, row)?;
        stored.ids.push(id);
        // Taken now, the newest note, before a later row's pushes it out.
        stored.leaves.push(hints::leaf_of(id).unwrap_or(hints::NO_LEAF));
        if together.undo == Undo::Log {
            tx.log(UndoEntry::Inserted { table: together.table.clone(), storage: Arc::clone(&together.storage), id })?;
        }
    }
    Ok(())
}

/// Whether `desc` qualifies for extents (RULES.md D1147). It does with no
/// constraint but NOT NULL and CHECKs that read no other table (D1148),
/// and no column of a large object.
fn qualifies(desc: &TableDesc) -> bool {
    qualifying(desc, |c| match &c.kind {
        ConstraintKind::NotNull(_) => true,
        ConstraintKind::Check { reads, .. } => reads.is_empty(),
        ConstraintKind::Unique { .. } | ConstraintKind::ForeignKey(_) | ConstraintKind::Connection(_) => false,
    })
}

/// Whether every constraint of `desc` is one `own` takes, and no column of
/// it is of a large object.
fn qualifying(desc: &TableDesc, own: impl Fn(&ConstraintDesc) -> bool) -> bool {
    desc.constraints.iter().all(own) && !desc.columns.iter().any(|c| matches!(c.data_type, DataType::Lob { .. }))
}

impl State {
    /// \[DESIGN\] RULES.md D1148, D1235. Puts the rows `columns` holds, the
    /// columns of the table of `together` each by its records, in its
    /// storage as one group. It does so if its load writes groups of as
    /// many rows or more and the storage takes them so. It logs the group,
    /// with its extent as its record, or else its rows, decoded, as
    /// `stored_together` logs rows. It adds their entries to its indexes
    /// (`keyed.rs`). It returns their ids, in order, and whether each was
    /// alone in every unique index. It returns none if the group was not
    /// written, so the rows go in as rows.
    ///
    /// # Errors
    ///
    /// As `prepare_write`, `Loading::insert_records`, logging and
    /// `index_group` fail.
    pub(in crate::db) fn insert_records(&self, tx: &Txn, together: &Together<'_>, columns: &[Records]) -> Result<Option<Gone>> {
        let count = columns.first().map_or(0, Records::len);
        // A group takes as many rows as its load's groups do at most, as rows given are split.
        // [EXTENSION] A spanning table's rows go to the ranges their keys
        // go to, as rows (RULES.md D3775).
        let fits = together.grouped.filter(|&most| count <= most && together.span.is_none());
        let Some(loading) = fits.and_then(|_| together.storage.loading()) else { return Ok(None) };
        self.prepare_write(tx, together.table)?;
        // Held to the last entry, so a checkpoint holds the group and its entries or neither.
        let _gate = self.tx.gate.enter();
        let Some(loaded) = loading.insert_records(tx.id, columns, true)? else { return Ok(None) };
        self.counted_inserts(together.table, loaded.ids.len());
        let logged = self.logged_records(tx, together, columns, &loaded)?;
        if together.indexes.is_empty() {
            return Ok(Some(Gone { alone: vec![true; loaded.ids.len()], ids: loaded.ids }));
        }
        let desc = self.table_desc(together.table)?;
        let rows = match logged {
            Some(rows) => rows,
            None => keyed::sparse_rows(desc, columns, &together.key_reads())?,
        };
        let alone = Self::index_group(tx, together, (&rows, &loaded.ids))?;
        Ok(Some(Gone { ids: loaded.ids, alone }))
    }

    /// \[EXTENSION\] Adds `rows` rows inserted together to the counts of
    /// `table`, once for them all (RULES.md D2681). A row inserted alone is
    /// counted through what its statement resolved (`Writing`).
    fn counted_inserts(&self, table: &QualifiedName, rows: usize) {
        if let Ok(lock) = self.lock_of(table) {
            lock.activity.wrote(Wrote::inserted(rows));
        }
    }

    /// Logs the group `loaded`, of the rows `columns` holds, if the table
    /// of `together` logs its changes. Its extent is its record. Without
    /// one its rows are logged, decoded, and it returns them.
    fn logged_records(&self, tx: &Txn, together: &Together<'_>, columns: &[Records], loaded: &Loaded) -> Result<Option<Vec<Row>>> {
        if !together.logs {
            return Ok(None);
        }
        let table = together.table;
        if let Some(extent) = &loaded.extent {
            self.log_extent(tx, table, &loaded.ids, extent)?;
            return Ok(None);
        }
        let rows = self.decoded_rows(table, columns)?;
        let mut from = 0;
        while let Some(rest) = rows.get(from..).filter(|r| !r.is_empty()) {
            let taken = record_rows(rest);
            let made = loaded.ids.get(from..from.saturating_add(taken)).unwrap_or_default();
            self.log_rows(tx, table, made, rest.get(..taken).unwrap_or_default())?;
            from = from.saturating_add(taken);
        }
        Ok(Some(rows))
    }

    /// Logs the group of `table` of the rows `ids`, whose extent `extent`
    /// is its record (RULES.md D1146).
    fn log_extent(&self, tx: &Txn, table: &QualifiedName, ids: &[RowId], extent: &[u8]) -> Result<()> {
        #[cfg(feature = "test-hooks")]
        crate::txn::row_logged();
        let span = (ids.first().copied().unwrap_or_default(), ids.last().copied().unwrap_or_default());
        let head = group_record_head(tx.id, (table, self.generation_of(table)), span, extent.len());
        tx.log_parts(&[&head, extent], u64::try_from(ids.len()).unwrap_or(u64::MAX))
    }

    /// Logs `rows` of `table`, of the ids `ids`, as one record.
    fn log_rows(&self, tx: &Txn, table: &QualifiedName, ids: &[RowId], rows: &[Row]) -> Result<()> {
        #[cfg(feature = "test-hooks")]
        crate::txn::row_logged();
        // Checked before the record is encoded, as `Record::sized` checks.
        crate::bytes::fits(rows.len(), "a record's rows")?;
        rows.iter().try_for_each(|row| crate::value::codec::sized(row))?;
        let record = insert_rows_record(tx.id, (table, self.generation_of(table)), ids, rows);
        tx.log_encoded(&record, u64::try_from(ids.len()).unwrap_or(u64::MAX))
    }

    /// The description of `table`.
    fn table_desc(&self, table: &QualifiedName) -> Result<&TableDesc> {
        self.catalog.table(table).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] {table} does not exist")))
    }

    /// The rows of `columns`, the columns of `table` each by its records,
    /// each value decoded.
    fn decoded_rows(&self, table: &QualifiedName, columns: &[Records]) -> Result<Vec<Row>> {
        let desc = self.table_desc(table)?;
        (0..columns.first().map_or(0, Records::len)).map(|n| keyed::decoded_row(desc, columns, n)).collect()
    }
}

/// Adds the entries of `rows`, of row ids `ids`, to the index of `ix`, in
/// their order, as `index_add` adds each, and logs their undo entry. Each
/// row's leaf of `leaves`, if it has one, is noted first, so its entry's
/// hint is that leaf (RULES.md D3715). For a unique index, each row not
/// alone under its key is marked so in `alone`, and each is noted in `tx`
/// if `notes`.
fn index_rows(tx: &Txn, ix: &Indexed, (rows, ids, leaves): (&[Row], &[RowId], &[u64]), (notes, alone): (bool, &mut [bool])) -> Result<()> {
    let mut entries: Vec<(Key, RowId)> = Vec::with_capacity(rows.len());
    let mut each = Vec::new();
    for (n, ((row, &id), lone)) in rows.iter().zip(ids).zip(alone.iter_mut()).enumerate() {
        let key = ix.desc.computed_key(row)?;
        if !ix.desc.holds(&key) {
            continue;
        }
        let id = State::entry_id(ix.partition, id)?;
        if let Some(&leaf) = leaves.get(n).filter(|&&leaf| leaf != hints::NO_LEAF) {
            hints::note(id, leaf);
        }
        // For a unique index, whether it is the key's only entry, so its
        // constraint need not look for another row. An index a load holds
        // back is no unique one, and gives none.
        let only = if ix.held { false } else { ix.index.insert_from(&key, id, ix.desc.unique)? };
        if ix.desc.unique {
            *lone = *lone && only;
            each.push((id, only));
        }
        entries.push((key, id));
    }
    if notes && !each.is_empty() {
        tx.note_alone_rows(&ix.desc.name, &mut each.into_iter())?;
    }
    if entries.is_empty() {
        return Ok(());
    }
    tx.log(UndoEntry::IndexInsertedRows { table: ix.desc.table.clone(), index: Arc::clone(&ix.index), entries })
}

/// How many of `rows`, at least one, one record holds. That is as many as
/// come to `RECORD_BYTES`.
fn record_rows(rows: &[Row]) -> usize {
    let mut bytes = 0_usize;
    let fit = rows.iter().take_while(|row| {
        bytes = bytes.saturating_add(row_bytes(row));
        bytes <= RECORD_BYTES
    });
    fit.count().max(1)
}

/// [X3.135-1986 §8.7 GR1c] Inserts the rows `rows` holds into `table`, of
/// transaction `tx`, noting each in `effects`. They go a batch at a time,
/// read where they are held, if the table takes its rows together. Else
/// they go one at a time, each where its partition holds it (RULES.md
/// D155). The insert is part `load` of a load, if given. Else, with a batch
/// of rows or more, it is a load of its own (RULES.md D532). A load's part
/// that ends it ends the load.
///
/// # Errors
///
/// As `State::insert_rows`, `State::insert_routed`, `Effects::inserted`
/// and `load::end` fail.
pub(super) fn insert_held(
    (st, tx): (&State, &Txn),
    table: &QualifiedName,
    rows: &mut HeldRows<Row>,
    effects: &mut Effects<'_>,
    load: Option<Load>,
) -> Result<()> {
    let load = load.or_else(|| (rows.len() >= BATCH_ROWS).then_some(Load::Alone));
    // [EXTENSION] A load's rows written are its statement's progress, against the rows it holds (RULES.md D2644).
    let watched = load.map(|_| tx.stop.activity().watch_one(LOAD, (u64::try_from(rows.len()).ok(), 1), &st.ran.pace));
    let mut told = Telling::to(watched.as_ref().and_then(crate::exec::progress::Watched::first));
    if rows.len() < 2 || !st.inserts_together(table)? {
        // [DESIGN] RULES.md D872. In a table that is not partitioned, each
        // row goes alone, written by what its writes need of the table,
        // found once. In a partitioned one, each goes where it is routed.
        if st.catalog.partitioning().is_partitioned(table) {
            rows.visit(&mut |row| {
                told.add(1);
                st.insert_routed(tx, table, row).and_then(|(leaf, id)| effects.inserted(&leaf, id, row))
            })?;
        } else {
            let writing = st.writing(table)?;
            rows.visit(&mut |row| {
                told.add(1);
                st.insert_row_in(tx, &writing, row).and_then(|id| effects.inserted(table, id, row))
            })?;
        }
        told.tell();
        return load::end(st, tx, load);
    }
    // Checked as each goes in where it may be, so most need no note.
    let mut checked = st.rows_checked(table, effects);
    let mut together = st.together(table)?;
    if load.is_some() && checked.is_some() {
        load::hold_back(st, tx, &mut together)?;
    }
    let each = together.grouped.unwrap_or(BATCH_ROWS).max(1);
    rows.visit_slices(&mut |held| {
        for batch in held.chunks(each) {
            inserted(st, (tx, &together), batch, (&mut checked, &mut *effects))?;
            told.batch(u64::try_from(batch.len()).unwrap_or(u64::MAX));
        }
        Ok(())
    })?;
    told.tell();
    load::end(st, tx, load)
}

/// Whether an INSERT of `rows` rows is a load of its own (RULES.md D532).
pub(super) fn loads_alone(rows: usize) -> bool {
    rows >= BATCH_ROWS
}

/// \[DESIGN\] Puts `rows`, of a compiled program's INSERT run straight on
/// `table` (RULES.md D901), fewer than a load's, in it as `insert_held`
/// puts them. They go together, under one log record, where the table
/// takes its rows so and there are two or more. Else each goes by what its
/// writes need of the table, found once (D872). Nothing is noted for the
/// statement's end, which checks each row as it is held
/// (`State::end_straight_rows`). It returns the id of each, in order, and
/// whether its key was its key's only entry in every unique index. A row
/// inserted alone notes that in its transaction instead.
///
/// # Errors
///
/// As `insert_held` fails.
pub(super) fn insert_straight((st, tx): (&State, &Txn), table: &QualifiedName, rows: &mut HeldRows<Row>) -> Result<Vec<(RowId, bool)>> {
    let mut gone = Vec::with_capacity(rows.len());
    if rows.len() < 2 || !st.inserts_together(table)? {
        let writing = st.writing(table)?;
        rows.visit(&mut |row| {
            gone.push((st.insert_row_in(tx, &writing, row)?, false));
            Ok(())
        })?;
        return Ok(gone);
    }
    let together = st.together(table)?;
    rows.visit_slices(&mut |held| {
        for batch in held.chunks(BATCH_ROWS) {
            let went = st.insert_rows(tx, &together, batch, false)?;
            gone.extend(went.ids.into_iter().zip(went.alone));
        }
        Ok(())
    })?;
    Ok(gone)
}

/// Inserts `batch` into the table of `together` and notes each row that
/// needs it in `effects`.
fn inserted(
    st: &State,
    (tx, together): (&Txn, &Together<'_>),
    batch: &[Row],
    (checked, effects): (&mut Option<RowsChecked<'_>>, &mut Effects<'_>),
) -> Result<()> {
    if let Some(c) = checked.as_mut() {
        for row in batch {
            c.check((st, tx), row)?;
        }
    }
    let gone = st.insert_rows(tx, together, batch, checked.is_none())?;
    for ((row, id), alone) in batch.iter().zip(gone.ids).zip(gone.alone) {
        if checked.as_ref().is_none_or(|c| c.needs_note(alone)) {
            effects.inserted(together.table, id, row)?;
        }
    }
    Ok(())
}
