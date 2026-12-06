//! The reads of a table's rows. They are a scan, in its storage's order or in an
//! order asked for, told the simple conditions a filter over it has, and a
//! probe of an index. A located read follows each row with its id
//! (`LogicalPlan::Scan`), so a MERGE can change the target row each joined
//! row was read of [ISO/IEC 9075-2:2023 §14.12 GR6a]. Each row is read only
//! while the statement is not canceled (RULES.md D44).

mod decided;
pub(in crate::exec) use decided::Deciding;
mod encoded;

use std::sync::Arc;

use super::entries::{Pruning, Reading, entry_row};
use super::read::Asked;
use super::{RowIter, broken, execute, failed, sort};
use crate::catalog::{IndexDesc, KeyShape, QualifiedName};
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::exec::Db;
use crate::index::{Entries as IndexEntries, Index, KeyOrder, KeyProjection, Probe, Used, Uses, used};
use crate::logical::{Cond, Most, SortKey, pushed_conjuncts};
use crate::physical::{Plan, ProbeSlot, Watch};
use crate::storage::{self, Batch, Condition, Conjunction, Row, RowId, ScanOrder, TableStorage};
use crate::txn::{TableLock, TxId, checked, counted_for, watched_scan};
use crate::value::SortOrder;

/// A table to read, with its name, the columns read, whether each row is
/// followed by its id, and its node's count of rows read, if it counts
/// (RULES.md D2642).
type ReadOf<'a> = (&'a QualifiedName, &'a [usize], bool, &'a Watch);

/// The row `row` of id `id`, followed by the id if `located` as the last
/// column of a located read (`storage::located`).
pub(super) fn read_row(located: bool, (id, mut row): (RowId, Row)) -> Row {
    if located {
        row.push(storage::located(id));
    }
    row
}

/// \[EXTENSION\] The lock of `table`, whose counts a scan of its own rows
/// adds to as it ends, and the one scan it begins (RULES.md D2681). The
/// lock is found once, as the scan is opened.
pub(super) fn of_table(db: &State, table: &QualifiedName) -> Option<(Arc<TableLock>, u64)> {
    db.lock_of(table).ok().map(|lock| (Arc::clone(lock), 1))
}

/// The rows a batch holds, as a scan by batch counts them read.
pub(super) fn batch_rows(batch: &Batch) -> u64 {
    u64::try_from(batch.rows).unwrap_or(u64::MAX)
}

/// The rows of the scan `plan`.
#[inline(never)]
pub(super) fn scanned_plan(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::SeqScan { table, columns, order, backward, most, located, watch, .. } = plan else {
        return failed(broken("a scan is not one"));
    };
    if order.is_empty() {
        return scanned((&table, &columns, located, &watch), None, db, tx);
    }
    ordered_scan((&table, &columns, located, &watch), (&order, backward, most), None, db, tx)
}

/// The rows of `table`, `columns` read, in the order of the columns
/// `order`, each descending if `backward`, as ORDER BY sorts them
/// [X3.135-1986 §8.3 GR3b], only those `condition` may match if given.
/// They are read so by its storage (`TableStorage::scan_ordered`), or else
/// read and sorted if it cannot, its option changed since the plan was
/// made, the first `most` alone if only those are asked for.
fn ordered_scan(
    (table, columns, located, watch): ReadOf<'_>,
    (order, backward, most): ScanOrder<'_>,
    condition: Option<&Conjunction>,
    db: &Db,
    tx: TxId,
) -> RowIter {
    let storage = match db.storage_of(table) {
        Ok(storage) => Arc::clone(storage),
        Err(e) => return failed(e),
    };
    let counts = (db.tx.stop_of(tx), watch.counted().cloned());
    if let Some(rows) = Arc::clone(&storage).scan_ordered(tx, columns, (order, backward, most), condition) {
        return Box::new(watched_scan(rows.map(move |read| read.map(|r| read_row(located, r))), counts, |_| 1, of_table(db, table)));
    }
    let read = match condition {
        Some(c) => storage.scan_where(tx, columns, c),
        None => storage.scan(tx, columns),
    };
    // Sorted as ORDER BY sorts, in a work area that spills (RULES.md D38).
    // A row's id, last, is no sort key.
    let keys: Vec<SortKey> = order.iter().map(|&column| SortKey::new(column, SortOrder::of(backward, None))).collect();
    let rows: RowIter = Box::new(watched_scan(read.map(move |r| r.map(|r| read_row(located, r))), counts, |_| 1, of_table(db, table)));
    match most {
        Some(rows_asked) => sort::first(&keys, rows, Most { rows: rows_asked, ties: false }, db, tx),
        None => sort::sort(&keys, rows, db, tx),
    }
}

/// The rows of `table`'s columns `columns`, only those `condition` may
/// match if given.
#[inline(never)]
fn scanned((table, columns, located, watch): ReadOf<'_>, condition: Option<&Conjunction>, db: &Db, tx: TxId) -> RowIter {
    match db.storage_of(table) {
        Ok(storage) => {
            let storage = Arc::clone(storage);
            let read = match condition {
                Some(c) => storage.scan_where(tx, columns, c),
                None => storage.scan(tx, columns),
            };
            let counts = (db.tx.stop_of(tx), watch.counted().cloned());
            Box::new(watched_scan(read.map(move |r| r.map(|r| read_row(located, r))), counts, |_| 1, of_table(db, table)))
        }
        Err(e) => failed(e),
    }
}

/// The rows of `input`, under a filter on `cond`. A scan is told the
/// conditions, if it has simple ones (`logical::pushed_conjuncts`).
pub(super) fn filtered_input(input: Plan, cond: &Cond, db: &Db, tx: TxId) -> RowIter {
    match (input, pushed_conjuncts(cond)) {
        // [EXTENSION] A table whose rows lie on other ranges too is scanned
        // through the executor, which reaches them (RULES.md D3774).
        (Plan::SeqScan { table, columns, order, backward, located, watch, .. }, Some(condition))
            if !super::reach::table_reaches(db, &table) =>
        {
            if order.is_empty() {
                return scanned((&table, &columns, located, &watch), Some(&condition), db, tx);
            }
            ordered_scan((&table, &columns, located, &watch), (&order, backward, None), Some(&condition), db, tx)
        }
        // [EXTENSION] a counted scan told them too (RULES.md D378).
        (Plan::Counted(c), Some(_)) => super::counted::through(*c, db, |counted| filtered_input(counted, cond, db, tx)),
        (input, _) => execute(input, db, tx),
    }
}

/// \[EXTENSION\] As `filtered_input`, a scan of `input` read on its own
/// range alone (RULES.md D3774).
pub(super) fn filtered_here(input: Plan, cond: &Cond, db: &Db, tx: TxId) -> RowIter {
    match (input, pushed_conjuncts(cond)) {
        (Plan::SeqScan { table, columns, order, backward, located, watch, .. }, Some(condition)) => {
            if order.is_empty() {
                return scanned((&table, &columns, located, &watch), Some(&condition), db, tx);
            }
            ordered_scan((&table, &columns, located, &watch), (&order, backward, None), Some(&condition), db, tx)
        }
        (scan @ Plan::SeqScan { .. }, None) => scanned_plan(scan, db, tx),
        (scan @ Plan::IndexScan { .. }, _) => indexed(scan, db, tx),
        (input, _) => execute(input, db, tx),
    }
}

/// The rows the index scan `plan` finds, in index order or reversed. Of a
/// covering scan they are made of their entries where it may
/// (`entry_row`). Of a scan deciding a conjunct they are those it holds of
/// (`decided.rs`). Never
/// inlined into `execute`, whose frame every level of a plan adds to the
/// stack (RULES.md R-CF-6), as are the helpers below.
#[inline(never)]
pub(super) fn indexed(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::IndexScan { table, index, probe, slots, reverse, covering, columns: needed, located, decided, watch, .. } = plan else {
        return failed(broken("an index scan is not one"));
    };
    let probe = match slotted(probe, &slots, db) {
        Ok(probe) => probe,
        Err(e) => return failed(e),
    };
    if let Probe::Xml(asked) = &probe
        && asked.answered
    {
        return super::answered::answered(db, tx, (&table, &index, asked), (&needed, located));
    }
    let width = covering.then(|| db.catalog.table(&table).map(|t| t.columns.len())).flatten();
    // A scan deciding its entries, reading no column, reads few rows.
    let reads_rows = !(decided.is_some() && needed.is_empty());
    let deciding = decided.map(|decided| Deciding::new(*decided, db, tx, &table, (needed.is_empty(), located)));
    let opened = match probed(db, &table, &index, &probe) {
        Ok(opened) => opened,
        Err(e) => return failed(e),
    };
    // [DESIGN] (RULES.md D821) A scan that reads each entry's row and
    // checks it in place compares the keys as the index holds them.
    let in_place = deciding.is_none() && width.is_none() && opened.plain();
    if let Some(found) = in_place.then(|| Arc::clone(&opened.index).search_encoded(&probe, order_of(reverse))).flatten() {
        return encoded::rows(opened, found, (&needed, located, &watch), db, tx);
    }
    let Found { storage, ix, entries, projection, read, pruning, mark } = opened.searched(&probe, (reverse, reads_rows));
    if let Err(e) = read.record(&*storage, tx) {
        return failed(e);
    }
    let mut reading = Reading::of(&ix, Some(&needed), projection).pruned(pruning).marked(mark);
    let rows = counted_for(entries, (db.tx.stop_of(tx), watch.counted().cloned()), |_| 1).filter_map(move |entry| {
        let row = |(key, id)| {
            let row = match &deciding {
                Some(deciding) => deciding.row((&*storage, &ix), &mut reading, (tx, id), &key)?,
                None => entry_row(&*storage, (&ix, width), &mut reading, (tx, id), key)?,
            };
            Ok(row.map(|row| read_row(located, (id, row))))
        };
        entry.and_then(row).transpose()
    });
    Box::new(checked(rows, db.tx.stop_of(tx)))
}

/// `probe`, its slots placed with their values in `db` (RULES.md D610).
///
/// # Errors
///
/// As `Db::probe`.
pub(super) fn slotted(probe: Probe, slots: &[ProbeSlot], db: &Db) -> Result<Probe> {
    if slots.is_empty() {
        return Ok(probe);
    }
    Ok(db.probe(&probe, slots)?.into_owned())
}

/// What an index found, its entries and how to read their rows.
pub(super) struct Found {
    pub(super) storage: Arc<dyn TableStorage>,
    /// The index's key.
    pub(super) ix: KeyShape,
    /// The entries, in index order or reversed, read as they are taken,
    /// counted as the index's (RULES.md D522).
    pub(super) entries: Used<IndexEntries>,
    /// How the entries project the keys, if they hold projections of them.
    pub(super) projection: Option<Arc<dyn KeyProjection>>,
    /// What the probe read, which callers record before taking an entry.
    pub(super) read: Asked,
    /// What takes back the entries of rows gone for every reader it meets
    /// (RULES.md D837), or none of a global index, whose rows are its
    /// partitions'.
    pub(super) pruning: Option<Pruning>,
    /// What the table said before the index was searched, which a row is
    /// asked visible to every reader with (`TableStorage::visible_mark`).
    pub(super) mark: u64,
}

/// What an engine is told a probe of `ix` reads, but for a region an index
/// names (`read.rs`). A key by a sort key is no value of its columns, so
/// the probe cannot say which rows it chose, and the engine is told every
/// row with a key. It is never narrower than the index, so it may refuse
/// more commits, and never fewer (RULES.md D60).
pub(in crate::exec) fn asked(ix: &KeyShape, probe: Probe) -> Condition {
    // Storage cannot tell which rows a function or an XML lookup selects
    // (D34, D106), nor which an expression's values select (RULES.md D92).
    // So the read is recorded as one of the whole table, nulls too, and
    // conflict checks miss no match.
    if probe.opaque() || ix.has_expressions() {
        return Condition { columns: Vec::new(), probe: Probe::All };
    }
    let probe = if ix.is_collated() { Probe::All } else { probe };
    Condition { columns: ix.columns.clone(), probe }
}

/// What `index` finds for `probe`, in index order, or reversed, read as
/// it is taken, the index told whether the rows found are read
/// (`Index::search_for`). Callers look for a cancel as each entry is read
/// (RULES.md D44). The rows are chosen by a condition, so callers tell the
/// table's engine (`TableStorage::read_by_condition`).
pub(super) fn probe_index(
    db: &State,
    table: &QualifiedName,
    index: &str,
    probe: &Probe,
    (reverse, reading): (bool, bool),
) -> Result<Found> {
    Ok(probed(db, table, index, probe)?.searched(probe, (reverse, reading)))
}

/// The order of a search, reversed or not.
fn order_of(reverse: bool) -> KeyOrder {
    if reverse { KeyOrder::Descending } else { KeyOrder::Ascending }
}

/// An index a probe reads, found but not yet searched, and how to read
/// its rows.
pub(super) struct Probed {
    storage: Arc<dyn TableStorage>,
    /// The index's key.
    ix: KeyShape,
    index: Arc<dyn Index>,
    uses: Option<Arc<Uses>>,
    /// What the probe reads, which callers record before taking an entry.
    read: Asked,
    /// As `Found`'s.
    pruning: Option<Pruning>,
}

/// The index `index` of `table` that `probe` reads, and its table's
/// storage. [EXTENSION] Of a global index it is its partitions' rows, each
/// read from its partition (RULES.md D157).
fn probed(db: &State, table: &QualifiedName, index: &str, probe: &Probe) -> Result<Probed> {
    let global = crate::catalog::is_global_index(index);
    let storage: Arc<dyn TableStorage> =
        if global { Arc::new(crate::db::partitions::dispatch::Dispatched::of(db, table)?) } else { Arc::clone(db.storage_of(table)?) };
    let ix =
        db.catalog.index(index).map(IndexDesc::key_shape).ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no index {index}")))?;
    let uses = db.uses_of(index);
    let index = Arc::clone(db.index_of(index)?);
    let read = Asked::of(&*index, &ix, probe);
    let pruning = (!global).then(|| Pruning::of(&index, &db.tx));
    Ok(Probed { storage, ix, index, uses, read, pruning })
}

impl Probed {
    /// Whether its rows are checked in place by their key's values
    /// (`entries::fetch`). They are of a key of the columns as they are, by no
    /// sort key, whose entries hold the keys themselves.
    fn plain(&self) -> bool {
        !self.ix.is_collated() && !self.ix.has_expressions() && self.index.key_projection().is_none()
    }

    /// Its entries for `probe`, in index order or reversed, the index told
    /// whether their rows are read.
    fn searched(self, probe: &Probe, (reverse, reading): (bool, bool)) -> Found {
        let Probed { storage, ix, index, uses, read, pruning } = self;
        let projection = index.key_projection();
        // Before the search, which may copy entries as it begins (RULES.md D34).
        let mark = storage.visible_mark();
        let entries = used(index.search_for(probe, order_of(reverse), reading), uses);
        Found { storage, ix, entries, projection, read, pruning, mark }
    }
}

// Unit tests of located reads (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;

// Unit tests that a covering scan makes no row of an entry collection took
// back after the scan copied it (RULES.md D34, R-TEST-1).
#[cfg(test)]
mod settled_tests;
