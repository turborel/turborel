//! \[DESIGN\] Escrow of increments, the statement's side (RULES.md D452).
//! `escrow_of` decides which searched UPDATE may reserve its increments
//! instead of writing its rows. `State::reserve_row` reserves a row's, and
//! `State::fold` applies them as the transaction commits. Each table keeps
//! the reservations themselves (`txn/escrow.rs`).

use std::sync::Arc;

use crate::catalog::{ConstraintDesc, ConstraintKind, QualifiedName, TableDesc};
use crate::db::State;
use crate::db::delta::Collector;
use crate::db::integrity::Effects;
use crate::db::write::Written;
use crate::error::Result;
use crate::exec::{Subqueries, eval};
use crate::logical::{Cond, Expr, LogicalPlan, cond_columns, expr_columns};
use crate::settings::ON;
use crate::settings::escrow::TRANSACTION_ESCROW;
use crate::storage::{Row, RowId, column_bit};
use crate::txn::escrow::{Reservation, bit, changed};
use crate::txn::writing::Writing;
use crate::txn::{Again, Concurrency, LockWait, Timestamp, Txn, UndoEntry};
use crate::value::{ArithOp, DataType, Decimal, Value, arith, assign};

/// The rule cited when a sum leaves its column's type. It is never told,
/// because a reservation that would not fit is not taken, and its row is
/// written as any other.
const BOUND: &str = "RULES.md D452";
/// The times a reservation is tried as its row changes under it, before
/// the row is written as any other.
const TRIES: usize = 8;
/// The last column a mask tells apart. It stands for every later one too.
const LAST: usize = 63;

/// A row as a reservation finds it.
enum Settled {
    /// No change of the guarded columns is pending. It holds the row and
    /// the commit timestamp of its version.
    Row(Row, Timestamp),
    /// Absent or deleted.
    Gone,
    /// A change is pending, or was waited for, so the row is read again.
    Again,
}

impl Settled {
    /// Whether it is `row`, in the columns of `guarded`, with no change of
    /// them pending.
    fn is(&self, row: &Row, guarded: u64) -> bool {
        match self {
            Settled::Row(now, _) => changed(row, now) & guarded == 0,
            Settled::Gone | Settled::Again => false,
        }
    }
}

impl State {
    /// Whether `table` is partitioned or a partition.
    fn split(&self, table: &QualifiedName) -> bool {
        let partitioning = self.catalog.partitioning();
        partitioning.is_partitioned(table) || partitioning.of(table).is_some()
    }

    /// Whether column `c` of `table`, described by `desc`, is exact numeric
    /// and nothing but its values depends on it. No key, index, CHECK,
    /// domain or assertion may name it. NOT NULL alone may constrain it.
    fn free(&self, table: &QualifiedName, desc: &TableDesc, c: usize) -> bool {
        let Some(column) = desc.columns.get(c) else { return false };
        let exact = matches!(column.data_type, DataType::Exact { .. }) && column.domain.is_none();
        let indexed = self.catalog.indexes(table).iter().any(|ix| ix.columns.contains(&c) || !ix.expressions.is_empty());
        let asserted = self.catalog.constrained().reading_checks || self.catalog.assertions().iter().any(|a| reads(a, table));
        exact && !indexed && !asserted && desc.constraints.iter().all(|k| unconstrained(&k.kind, c))
    }

    /// \[DESIGN\] Reserves, for `tx`, the increments `deltas` to row `id` of
    /// `table`, which its statement read as `seen`, each guarding the
    /// columns of `guarded` (RULES.md D452). It gives whether all were
    /// reserved. None are when the row is gone, or a guarded column not
    /// added to changed since it was read. None are when the row's value
    /// plus every increment held, positive and negative apart, would leave
    /// the column's type. The row is then written as any other. While
    /// another transaction's change of a guarded column is pending, it
    /// waits for that one to end.
    ///
    /// # Errors
    ///
    /// The storage's, reading the row; the undo log's; a wait's.
    pub(super) fn reserve_row(
        &self,
        tx: &Txn,
        (table, id): (&QualifiedName, RowId),
        (seen, deltas, guarded): (&Row, &[(usize, Value)], u64),
    ) -> Result<bool> {
        let added = deltas.iter().fold(0, |mask, (c, _)| mask | bit(*c));
        let read = if added & bit(LAST) == 0 { guarded & !added } else { guarded };
        for _ in 0..TRIES {
            let (now, stamp) = match self.escrowed_row(tx, (table, id), (guarded, true))? {
                Settled::Row(now, stamp) => (now, stamp),
                Settled::Gone => return Ok(false),
                Settled::Again => continue,
            };
            if changed(seen, &now) & read != 0 {
                return Ok(false);
            }
            // Reserve and look at the row again with no write of it between
            // its look and its change. A short reservation is taken back at
            // once.
            let escrow = Arc::clone(&self.lock_of(table)?.escrow);
            let (whole, still) = escrow.exclusive(id, || -> Result<(bool, bool)> {
                let taken = self.take(tx, (table, id), &now, (deltas, guarded))?;
                let still = taken == deltas.len() && self.escrowed_row(tx, (table, id), (guarded, false))?.is(&now, guarded);
                if !still {
                    self.give_back(tx, (table, id), deltas.get(..taken).unwrap_or_default())?;
                }
                Ok((taken == deltas.len(), still))
            })?;
            if !whole {
                return Ok(false);
            }
            if still {
                for (column, _) in deltas {
                    tx.log(UndoEntry::Escrowed { table: table.clone(), escrow: Arc::clone(&escrow), id, column: *column })?;
                }
                // [DESIGN] RULES.md D441. A sum bounded by a commit past its
                // snapshot is told once that commit is durable.
                if stamp > tx.snapshot() {
                    tx.depend(stamp);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Row `id` as it is now, if no other transaction's change of a column
    /// of `guarded`, or deletion, is pending; if one is, and `wait`, once
    /// that transaction ends.
    fn escrowed_row(&self, tx: &Txn, (table, id): (&QualifiedName, RowId), (guarded, wait): (u64, bool)) -> Result<Settled> {
        let newest = self.storage_of(table)?.newest(tx.id, id)?;
        let Some(row) = newest.row else { return Ok(Settled::Gone) };
        let touched = match &newest.pending {
            None => false,
            Some(None) => true,
            Some(Some(pending)) => changed(&row, pending) & guarded != 0,
        };
        if !touched {
            return Ok(Settled::Row(row, newest.stamp));
        }
        if let Some(writer) = newest.writer.filter(|_| wait) {
            drop(tx.wait_for_row((table, id), writer)?);
        }
        Ok(Settled::Again)
    }

    /// Reserves `deltas` on row `id`, now `now`, in order, as long as each
    /// fits. It gives how many were reserved.
    fn take(
        &self,
        tx: &Txn,
        (table, id): (&QualifiedName, RowId),
        now: &Row,
        (deltas, guarded): (&[(usize, Value)], u64),
    ) -> Result<usize> {
        let lock = self.lock_of(table)?;
        let Some(desc) = self.catalog.table(table) else { return Ok(0) };
        tx.escrowing(&lock.escrow);
        for (n, (c, delta)) in deltas.iter().enumerate() {
            let (Some(from @ Value::Exact(_)), Some(column)) = (now.get(*c), desc.columns.get(*c)) else { return Ok(n) };
            let reservation = Reservation { tx: tx.id, column: *c, delta: delta.clone(), guarded };
            if !lock.escrow.reserve((table, id), reservation, |held| Ok(fits(from, delta, (*c, &column.data_type), held)))? {
                return Ok(n);
            }
        }
        Ok(deltas.len())
    }

    /// Takes back the reservations of `taken` on row `id`.
    fn give_back(&self, tx: &Txn, (table, id): (&QualifiedName, RowId), taken: &[(usize, Value)]) -> Result<()> {
        let lock = self.lock_of(table)?;
        for (column, _) in taken {
            lock.escrow.take_back(tx.id, id, *column);
        }
        Ok(())
    }
}

impl State {
    /// \[DESIGN\] Applies the increments `tx` reserved, as it commits
    /// (RULES.md D452). This runs as a statement of its own, at a snapshot
    /// of its own, table by table and row by row in order. Each row's
    /// increments are one change of the row, written over its newest
    /// version as a READ COMMITTED statement's write is. Its reservations,
    /// held until it ends, keep any other transaction from changing what
    /// they add to meanwhile.
    ///
    /// # Errors
    ///
    /// A write's, as an UPDATE's, such as a deadlock, a timeout or a
    /// cancel.
    pub(crate) fn fold(&self, tx: &Txn) -> Result<()> {
        let tables = tx.reserved();
        if tables.is_empty() {
            return Ok(());
        }
        tx.begin_statement(|| true)?;
        for (table, own) in tables {
            self.fold_rows(tx, &table, &own)?;
        }
        Ok(())
    }

    /// \[DESIGN\] Applies now the increments `tx` reserved on `table`,
    /// because its statement is to read what they add to. So it reads its
    /// own sums (RULES.md D452). Each is taken back as applied, and put back
    /// if the statement is undone.
    ///
    /// # Errors
    ///
    /// The undo log's; a write's, as an UPDATE's.
    pub(crate) fn materialize(&self, tx: &Txn, table: &QualifiedName) -> Result<()> {
        let escrow = Arc::clone(&self.lock_of(table)?.escrow);
        let own = escrow.take_own(tx.id);
        let mut logged = Ok(());
        for (id, r) in &own {
            let (column, delta, guarded) = (r.column, r.delta.clone(), r.guarded);
            let entry = UndoEntry::Folded { table: table.clone(), escrow: Arc::clone(&escrow), id: *id, column, delta, guarded };
            logged = logged.and_then(|()| tx.log(entry));
            if logged.is_err() {
                escrow.put_back(*id, r.clone());
            }
        }
        logged?;
        self.fold_rows(tx, table, &own)
    }

    /// Applies `own`, increments reserved on rows of `table`, in the order
    /// of their rows, each row's as one change of it.
    ///
    /// \[DESIGN\] RULES.md D923. The table's writing is found once and told
    /// the columns the increments add to, so each row's write is a point
    /// write's (D875). It reads only those columns of the row it replaces,
    /// logs only them, and looks at no index, because no key or index names
    /// a column reserved on (D452). A column past the last a mask tells
    /// apart leaves the rows written whole.
    fn fold_rows(&self, tx: &Txn, table: &QualifiedName, own: &[(RowId, Reservation)]) -> Result<()> {
        let Some(desc) = self.catalog.table(table) else { return Ok(()) };
        let set = own.iter().try_fold(0_u64, |set, (_, r)| column_bit(r.column).map(|bit| set | bit));
        let writing = self.writing(table)?;
        let writing = match set {
            Some(set) => writing.setting(set),
            None => writing,
        };
        let mut at = 0;
        while let Some((id, _)) = own.get(at) {
            let id = *id;
            let rows = own.get(at..).unwrap_or_default();
            let deltas = rows.get(..rows.iter().take_while(|(of, _)| *of == id).count()).unwrap_or_default();
            at = at.saturating_add(deltas.len());
            self.fold_one(tx, (&writing, id), (deltas, desc))?;
        }
        Ok(())
    }

    /// Row `id`'s increments `deltas` applied over its newest version,
    /// recomputed over a newer one if another transaction commits one
    /// first; none if the row is gone, deleted by `tx` itself.
    fn fold_one(
        &self,
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        (deltas, desc): (&[(RowId, Reservation)], &TableDesc),
    ) -> Result<()> {
        let Some(row) = self.storage_of(writing.table())?.newest(tx.id, id)?.row else { return Ok(()) };
        let mut recheck = |newer: &Row| Ok(Again::Update(added(newer, deltas, desc)?));
        self.fold_row(tx, (writing, id), &added(&row, deltas, desc)?, &mut recheck).map(|_| ())
    }
}

/// `row` with `deltas` added, each sum assigned to its column's type in
/// `desc`.
fn added(row: &Row, deltas: &[(RowId, Reservation)], desc: &TableDesc) -> Result<Row> {
    let mut out = row.clone();
    for (_, r) in deltas {
        let (Some(value), Some(column)) = (out.get(r.column), desc.columns.get(r.column)) else { continue };
        let sum = assign(arith(ArithOp::Add, value, &r.delta)?, &column.data_type, BOUND)?;
        if let Some(slot) = out.get_mut(r.column) {
            *slot = sum;
        }
    }
    Ok(out)
}

/// \[DESIGN\] The columns the reservations of the searched UPDATE `w`
/// guard, a bit a column, if it may reserve its increments rather than
/// write its rows (RULES.md D452). `effects` is what its statement does.
/// It must run at READ COMMITTED, waiting for locks, with
/// TRANSACTION.ESCROW on, on a table whose engine controls its own
/// concurrency (`Concurrency::Engine`), not the coordinator. Each SET
/// item is `c = c + e` or `c = c - e` of an exact numeric `c`, and `e`
/// reads neither the row nor a table. Its condition reads no table and
/// none of those columns. Nothing may see a sum before it is applied. So
/// there is no trigger, view check, portion, typed table or partition,
/// generated column, CHECK, assertion or domain, and none of the columns
/// is in a key or an index. The only delta table allowed is one of NEW or
/// FINAL rows whose reader shows none of the columns added to (D849).
pub(super) fn escrow_of(st: &Arc<State>, tx: &Txn, w: &Written, effects: &Effects<'_>) -> Option<u64> {
    let shown = effects.delta.as_ref().map_or(Some(0), Collector::shown)?;
    // A FINAL delta table's restriction is its own. Nothing the statement
    // writes changes the table once the reservation is taken.
    let restricted = effects.restricted.is_some() && effects.delta.is_none();
    if effects.triggered.is_some() || restricted {
        return None;
    }
    reserving(st, tx, w, shown)
}

/// \[DESIGN\] RULES.md D849. The columns the reservations of `w` guard, if
/// it may reserve its increments. Its delta table's reader, if any, shows
/// the columns of `shown`. They guard those as well, so what the reader
/// shows stays as it was read until the transaction ends, as a row held
/// would. There are none if it shows a column added to, because that sum
/// is not applied before the transaction commits.
pub(super) fn reserving(st: &Arc<State>, tx: &Txn, w: &Written, shown: u64) -> Option<u64> {
    let guarded = escrowed(st, tx, w)?;
    let added = w.bound.set.iter().fold(0, |mask, (c, _)| mask | bit(*c));
    (shown & added == 0).then_some(guarded | shown)
}

/// `escrow_of`'s guard, of a statement no trigger, delta table or table
/// none may change sees the rows of.
fn escrowed(st: &Arc<State>, tx: &Txn, w: &Written) -> Option<u64> {
    let b = &w.bound;
    let plain = b.checks.is_empty() && b.portion.is_none() && b.generated.is_empty() && b.desc.typed.is_none();
    let on = if let Value::Char(word) = w.db(st).settings.get(TRANSACTION_ESCROW) { word == ON } else { false };
    let engine = st.capabilities(&b.table).is_ok_and(|caps| matches!(caps.concurrency, Concurrency::Engine { .. }));
    // Its application waits for a row as it commits, as a statement
    // waiting for locks would, never refused for want of waiting.
    let waits = !tx.one_snapshot() && tx.lock_wait == LockWait::Wait && engine;
    if !waits || !plain || !on || st.split(&b.table) {
        return None;
    }
    let mut columns = Vec::new();
    for (c, e) in &b.set {
        columns.push(increment(*c, e.as_ref()?)?);
    }
    let read = if let LogicalPlan::Filter { cond, .. } = &b.rows { condition_columns(cond)? } else { Vec::new() };
    if columns.iter().any(|c| read.contains(c) || !st.free(&b.table, &b.desc, *c)) {
        return None;
    }
    let guarded = columns.iter().chain(&read).fold(0, |mask, &c| mask | bit(c));
    Some(guarded)
}

/// The increments `w`'s SET items make to row `seen`, which they made
/// `new`, each with its column. There are none if one is not an exact
/// number its column holds as it is, or not what made `new`. Its rows are
/// then written as any other's.
///
/// # Errors
///
/// An increment's evaluation's, as its SET item's.
pub(super) fn deltas(w: &Written, (seen, new): (&Row, &Row), subqueries: &dyn Subqueries) -> Result<Option<Vec<(usize, Value)>>> {
    let mut out = Vec::new();
    for (c, e) in &w.bound.set {
        let (Some(Expr::Arith(_, op, d)), Some(column), Some(from), Some(to)) =
            (e, w.bound.desc.columns.get(*c), seen.get(*c), new.get(*c))
        else {
            return Ok(None);
        };
        let added = eval(d, seen, subqueries)?;
        let delta = if matches!(op, ArithOp::Sub) { arith(ArithOp::Sub, &Value::Exact(Decimal::new(0, 0)), &added)? } else { added };
        let held = assign(delta.clone(), &column.data_type, BOUND).ok();
        let sum = arith(ArithOp::Add, from, &delta).ok().and_then(|sum| assign(sum, &column.data_type, BOUND).ok());
        if !(equal(held.as_ref(), &delta) && equal(sum.as_ref(), to)) {
            return Ok(None);
        }
        out.push((*c, delta));
    }
    Ok(Some(out))
}

/// Whether `a` is an exact number equal to `b`.
fn equal(a: Option<&Value>, b: &Value) -> bool {
    let difference = a.and_then(|a| arith(ArithOp::Sub, a, b).ok());
    if let Some(Value::Exact(d)) = difference { d.units == 0 } else { false }
}

/// The column a SET item `(c, e)` adds to, if `e` is `c + d` or `c - d`
/// of a `d` reading neither the row nor a table, invoking no routine and
/// drawing no sequence's value.
fn increment(c: usize, e: &Expr) -> Option<usize> {
    let Expr::Arith(a, ArithOp::Add | ArithOp::Sub, d) = e else { return None };
    let mut read = Vec::new();
    expr_columns(d, &mut read);
    let Expr::Column(of) = **a else { return None };
    (of == c && read.is_empty() && d.reads_nothing()).then_some(c)
}

/// The columns of the row `cond` reads, if it reads no table.
fn condition_columns(cond: &Cond) -> Option<Vec<usize>> {
    let mut read = Vec::new();
    cond_columns(cond, &mut read);
    cond.tables().is_empty().then_some(read)
}

/// Whether a constraint of kind `kind` leaves column `c` alone, but for
/// NOT NULL. A sum of exact numbers is not null.
fn unconstrained(kind: &ConstraintKind, c: usize) -> bool {
    match kind {
        ConstraintKind::NotNull(_) => true,
        ConstraintKind::Unique { columns, .. } => !columns.contains(&c),
        ConstraintKind::ForeignKey(fk) => !fk.columns.contains(&c),
        ConstraintKind::Check { .. } | ConstraintKind::Connection(_) => false,
    }
}

/// Whether assertion `a` reads `table`.
fn reads(a: &ConstraintDesc, table: &QualifiedName) -> bool {
    if let ConstraintKind::Check { reads, .. } = &a.kind { reads.contains(table) } else { false }
}

/// Whether `delta` added to column `column`, of type `ty`, whose value is
/// `value`, keeps it in its type whichever of the increments `held` apply
/// first. It checks the sum with every positive one, and with every
/// negative one.
fn fits(value: &Value, delta: &Value, (column, ty): (usize, &DataType), held: &[Reservation]) -> bool {
    let positive = |v: &Value| if let Value::Exact(d) = v { d.units > 0 } else { false };
    let deltas = held.iter().filter(|r| r.column == column).map(|r| &r.delta).chain([delta]);
    let (mut up, mut down) = (Some(value.clone()), Some(value.clone()));
    for d in deltas {
        let side = if positive(d) { &mut up } else { &mut down };
        *side = side.take().and_then(|sum| arith(ArithOp::Add, &sum, d).ok());
    }
    let within = |sum: Option<Value>| sum.is_some_and(|sum| assign(sum, ty, BOUND).is_ok());
    within(up) && within(down)
}
