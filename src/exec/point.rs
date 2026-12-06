//! \[DESIGN\] Direct point operations (RULES.md D752). A kept plan that is
//! one probe of a whole unique key, its columns given as the table holds
//! them, finds one row at most, so it is run without the executor's
//! operators. Its probe is placed with the run's values and the index
//! read, and the row of the one entry it sees is read of the columns
//! asked for alone (D751). It reads, records its read and counts its
//! entries as the index scan does (`scan::indexed`), so its rows, errors
//! and conflicts are those of the plan. Any other plan is run by the executor.

use std::borrow::Cow;
use std::mem;

mod keyed;

use super::entries::{Reading, entry_row, fetch};
use super::reach::probe_reaches;
use super::scan::{Found, probe_index, read_row};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::error::Result;
use crate::index::Probe;
use crate::logical::Expr;
use crate::physical::{Place, Plan, ProbeSlot, keepable, placed};
use crate::storage::{Row, RowId, row_id_of};
use crate::txn::{TxId, counted};
use crate::value::Value;
use std::sync::Arc;

/// Whether `st` runs a kept point plan as a point operation
/// (EXECUTOR.POINT_OPERATIONS, RULES.md D752).
pub(crate) fn point_operations(st: &State) -> bool {
    if let Value::Char(s) = st.settings.get(crate::settings::EXECUTOR_POINT_OPERATIONS) { s != crate::settings::OFF } else { true }
}

/// \[DESIGN\] A kept plan run as one point read (RULES.md D752). It holds
/// the probe of a whole unique key of `index` and the columns of its row
/// given.
#[derive(Debug, Clone)]
pub(crate) struct PointRead {
    table: QualifiedName,
    index: String,
    probe: Probe,
    slots: Vec<ProbeSlot>,
    /// The table's columns read of the row found.
    needed: Vec<usize>,
    /// Whether the index holds every column read (`Plan::IndexScan`).
    covering: bool,
    /// Whether the row's location follows its columns.
    located: bool,
    /// The columns given, by their places in the row read, or none if the
    /// row is given as read.
    outputs: Option<Vec<usize>>,
    /// Whether no column is given twice, so each is moved out of the row.
    distinct: bool,
    /// What probes its index by a whole key, if it is read so (`keyed.rs`).
    keyed: Option<keyed::Keyed>,
    /// \[EXTENSION\] Of a table spanning ranges, its index scan, sent to
    /// the other ranges a key of theirs is read on (`exec/spanned.rs`).
    spanning: Option<Box<Plan>>,
}

/// What `PointRead::read_as_is` gave.
pub(crate) enum AsIs {
    /// The row its transaction sees under the probe, none if it sees none.
    Read(Option<Row>),
    /// Nothing was read, as its probe's slots are not placed as they are.
    Unplaced,
}

impl PointRead {
    /// The point read `plan` is, if it is one. It is an index scan of a
    /// whole unique key (`physical::keepable`), alone or under a
    /// projection of its columns. The index is read from `st`, the state it
    /// was planned in.
    pub(crate) fn of(plan: &Plan, st: &State) -> Option<PointRead> {
        if !keepable(plan, st) {
            return None;
        }
        let (outputs, scan) = scan_of(plan)?;
        let Plan::IndexScan { table, index, probe, slots, covering, columns, located, decided, .. } = scan else { return None };
        // A scan deciding a condition of its own judges each row it reads
        // (`scan.rs`), which a point read does not.
        if decided.is_some() {
            return None;
        }
        // An XML lookup answered by its index is no point read.
        if let Probe::Xml(_) = probe {
            return None;
        }
        let distinct = outputs.as_ref().is_none_or(|o| o.iter().enumerate().all(|(i, c)| !o.get(..i).unwrap_or_default().contains(c)));
        let given = outputs.as_deref().filter(|_| !*located).map(|o| (o, distinct));
        let keyed = keyed::Keyed::of(st, (table, index), probe, (columns, *covering), given);
        Some(PointRead {
            keyed,
            table: table.clone(),
            index: index.clone(),
            probe: probe.clone(),
            slots: slots.clone(),
            needed: columns.clone(),
            covering: *covering,
            located: *located,
            outputs,
            distinct,
            spanning: st.catalog.table(table).is_some_and(|d| d.span != 0).then(|| Box::new(scan.clone())),
        })
    }

    /// The index it reads, which EXPLAIN names (RULES.md D980).
    pub(crate) fn index(&self) -> &str {
        &self.index
    }

    /// The row `tx` sees under the probe placed with `values`, its slots'
    /// values, of the columns given, or none if it sees none.
    ///
    /// # Errors
    ///
    /// As the index scan, for a value not of its slot's type, a probe of
    /// no index, the engine's refusal of the read (SQLCODE -911) or a
    /// failed read.
    pub(crate) fn read(&self, st: &Arc<State>, tx: TxId, values: &[Value]) -> Result<Option<Row>> {
        self.read_by(st, tx, placed(&self.probe, &self.slots, values)?)
    }

    /// As `read`, each of `values` placed as it is, not cast to its
    /// slot's type, of a correlated subquery's plan kept, whose slots are
    /// its outer references (RULES.md D675, D900). Its row is not read
    /// where a slot of its probe is not placed so here, an expression of
    /// its slot or a place that is no key column's, and the plan is
    /// filled and run instead.
    ///
    /// # Errors
    ///
    /// As `read`.
    pub(crate) fn read_as_is(&self, st: &Arc<State>, tx: TxId, values: &[Value]) -> Result<AsIs> {
        let Some(probe) = self.placed_as_is(values) else { return Ok(AsIs::Unplaced) };
        self.read_by(st, tx, Cow::Owned(probe)).map(AsIs::Read)
    }

    /// Its probe, each slot's value of `values` in its place as it is,
    /// as `physical::filled_plan_as_is` fills it.
    fn placed_as_is(&self, values: &[Value]) -> Option<Probe> {
        let mut probe = self.probe.clone();
        for s in &self.slots {
            let (None, Place::Key(n)) = (&s.expr, s.place) else { return None };
            let at = match &mut probe {
                Probe::Compare { value, .. } => (n == 0).then_some(value),
                Probe::Prefix { equal, then: None } => equal.get_mut(n),
                Probe::Prefix { then: Some(_), .. }
                | Probe::All
                | Probe::Columns(_)
                | Probe::Range { .. }
                | Probe::Predicate { .. }
                | Probe::Xml(_) => None,
            };
            *at? = values.get(s.slot.index)?.clone();
        }
        Some(probe)
    }

    /// `read`'s row, under `probe`, its slots placed.
    fn read_by(&self, st: &Arc<State>, tx: TxId, probe: Cow<'_, Probe>) -> Result<Option<Row>> {
        let Some(scan) = &self.spanning else { return self.read_here(st, tx, probe) };
        // [EXTENSION] A key is read here first, so a row of its own range
        // costs no look at the ranges, and one not here is read on the
        // range holding it, if another (RULES.md D3774).
        if let Some(row) = self.read_here(st, tx, Cow::Borrowed(probe.as_ref()))? {
            return Ok(Some(row));
        }
        if !probe_reaches(st, (&self.table, &self.index), &probe) {
            return Ok(None);
        }
        let sent = Self::sent(scan, probe.as_ref(), None);
        let Some(row) = super::spanned::elsewhere(sent, st, tx)?.into_iter().next() else { return Ok(None) };
        Ok(Some(self.given(row)))
    }

    /// `read_by`'s row of its own range.
    fn read_here(&self, st: &State, tx: TxId, probe: Cow<'_, Probe>) -> Result<Option<Row>> {
        let probe = match self.keyed(st, tx, probe, keyed::Asked::Given)? {
            keyed::Probed::Read(found) => return Ok(found.map(|found| self.given(read_row(self.located, found)))),
            keyed::Probed::Given(row) => return Ok(row),
            keyed::Probed::Unread(probe) => probe,
        };
        let searched = probe_index(st, &self.table, &self.index, &probe, (false, true))?;
        let Found { storage, ix, entries, projection, read, pruning, mark } = searched;
        read.record(&*storage, tx)?;
        let width = self.covering.then(|| st.catalog.table(&self.table).map(|t| t.columns.len())).flatten();
        let mut reading = Reading::of(&ix, Some(&self.needed), projection).pruned(pruning).marked(mark);
        // Each entry is counted and its read looked to for a cancel as the
        // scan does (RULES.md D44, D521).
        for entry in counted(entries, st.tx.stop_of(tx), |_| 1) {
            let (key, id) = entry?;
            // An entry of a version `tx` does not see finds no row
            // (`Index`), and the one it sees is the only one of its key.
            if let Some(row) = entry_row(&*storage, (&ix, width), &mut reading, (tx, id), key)? {
                return Ok(Some(self.given(read_row(self.located, (id, row)))));
            }
        }
        Ok(None)
    }

    /// The row `tx` sees under the probe placed with `values`, with its
    /// id and all its columns read. It is the object row of a kept UPDATE
    /// or DELETE, read as `exec::row_entries` reads its plan's.
    ///
    /// # Errors
    ///
    /// As `read`.
    pub(crate) fn entry(&self, st: &Arc<State>, tx: TxId, values: &[Value]) -> Result<Option<(RowId, Row)>> {
        self.entry_under(st, tx, self.placed(values)?)
    }

    /// Its probe placed with `values`, its slots' values, which `read` and
    /// `entry` look under. A caller that places it once, to learn whether
    /// its values place it, gives it to `entry_under` and it is not placed
    /// again (RULES.md D911).
    ///
    /// # Errors
    ///
    /// As `physical::placed`.
    pub(crate) fn placed(&self, values: &[Value]) -> Result<Cow<'_, Probe>> {
        placed(&self.probe, &self.slots, values)
    }

    /// `entry`, under `probe`, its probe placed already (`placed`).
    ///
    /// # Errors
    ///
    /// As `read`.
    pub(crate) fn entry_under(&self, st: &Arc<State>, tx: TxId, probe: Cow<'_, Probe>) -> Result<Option<(RowId, Row)>> {
        self.entry_reading(st, tx, probe, None)
    }

    /// \[DESIGN\] `entry_under`, of a caller that reads only `columns` of
    /// the row, if given (RULES.md D917). It is a row of its table's width
    /// with those in their places, and in every other whatever the table
    /// had at hand, null if it read none (`TableStorage::get_columns`). It
    /// is read whole where its index is not probed by a key of those
    /// columns.
    ///
    /// # Errors
    ///
    /// As `read`.
    pub(crate) fn entry_reading(
        &self,
        st: &Arc<State>,
        tx: TxId,
        probe: Cow<'_, Probe>,
        columns: Option<&[usize]>,
    ) -> Result<Option<(RowId, Row)>> {
        let Some(scan) = &self.spanning else { return self.entry_here(st, tx, probe, columns) };
        // [EXTENSION] A key is read here first, and one not here on the
        // range holding it, if another, whole, with the id naming it there
        // (RULES.md D3774, D3775).
        if let Some(found) = self.entry_here(st, tx, Cow::Borrowed(probe.as_ref()), columns)? {
            return Ok(Some(found));
        }
        if !probe_reaches(st, (&self.table, &self.index), &probe) {
            return Ok(None);
        }
        let width = st.catalog.table(&self.table).map_or(0, |t| t.columns.len());
        let sent = Self::sent(scan, probe.as_ref(), Some(width));
        let Some(mut row) = super::spanned::elsewhere(sent, st, tx)?.into_iter().next() else { return Ok(None) };
        let id = row.pop().map(|v| row_id_of(&v)).transpose()?.flatten();
        Ok(id.map(|id| (id, row)))
    }

    /// `entry_reading`'s row of its own range.
    fn entry_here(&self, st: &State, tx: TxId, probe: Cow<'_, Probe>, columns: Option<&[usize]>) -> Result<Option<(RowId, Row)>> {
        let asked = columns.filter(|columns| self.keyed_within(columns)).map_or(keyed::Asked::Whole, keyed::Asked::Of);
        let probe = match self.keyed(st, tx, probe, asked)? {
            keyed::Probed::Read(found) => return Ok(found),
            // A read of the whole row is never of some columns alone.
            keyed::Probed::Given(_) => return Ok(None),
            keyed::Probed::Unread(probe) => probe,
        };
        let searched = probe_index(st, &self.table, &self.index, &probe, (false, true))?;
        let Found { storage, ix, entries, projection, read, pruning, .. } = searched;
        read.record(&*storage, tx)?;
        let mut reading = Reading::of(&ix, None, projection).pruned(pruning);
        for entry in counted(entries, st.tx.stop_of(tx), |_| 1) {
            let (key, id) = entry?;
            if let Some(found) = fetch(&*storage, &ix, &mut reading, (tx, id), &key)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// \[EXTENSION\] Its index scan `scan` under `probe`, placed, to be sent
    /// to the other ranges: of its row as it reads it, or of every column
    /// of the table's `whole` and the row's id.
    fn sent(scan: &Plan, probe: &Probe, whole: Option<usize>) -> Plan {
        let mut sent = scan.clone();
        if let Plan::IndexScan { probe: at, slots, columns, covering, located, decided, .. } = &mut sent {
            probe.clone_into(at);
            slots.clear();
            *decided = None;
            if let Some(width) = whole {
                *located = true;
                *covering = false;
                *columns = (0..width).collect();
            }
        }
        sent
    }

    /// Of `row` as read, the columns given.
    fn given(&self, mut row: Row) -> Row {
        let Some(outputs) = &self.outputs else { return row };
        let value = |held: &mut Row, c: usize| {
            let at = held.get_mut(c);
            let found = if self.distinct { at.map(|v| mem::replace(v, Value::Null)) } else { at.map(|v| v.clone()) };
            found.unwrap_or(Value::Null)
        };
        outputs.iter().map(|&c| value(&mut row, c)).collect()
    }
}

/// The index scan `plan` is, and the columns it gives of the scan's row.
/// The scan alone gives all of them, a projection of its columns those.
fn scan_of(plan: &Plan) -> Option<(Option<Vec<usize>>, &Plan)> {
    let given = match plan {
        Plan::Project { exprs, input, .. } => (Some(exprs.iter().map(column_of).collect::<Option<Vec<usize>>>()?), &**input),
        Plan::IndexScan { .. } => (None, plan),
        Plan::Filter { .. }
        | Plan::Limit { .. }
        | Plan::SeqScan { .. }
        | Plan::Nearest(_)
        | Plan::Product { .. }
        | Plan::HashJoin { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::SemiJoin(_)
        | Plan::MarkJoin(_)
        | Plan::OuterJoin { .. }
        | Plan::Aggregate { .. }
        | Plan::Distinct { .. }
        | Plan::SetOp { .. }
        | Plan::System { .. }
        | Plan::Values { .. }
        | Plan::Append { .. }
        | Plan::MergeAppend { .. }
        | Plan::Sort { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Window { .. }
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_)
        | Plan::Parallel(..)
        | Plan::Transfer(_)
        | Plan::Counted(_) => return None,
    };
    Some(given)
}

/// The column `e` gives as it is, if it is one.
fn column_of(e: &Expr) -> Option<usize> {
    if let Expr::Column(c) = e { Some(*c) } else { None }
}

// Unit tests of point reads found as their plans are (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
