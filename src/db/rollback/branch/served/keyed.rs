//! \[EXTENSION\] What a branch does on its range (RULES.md D3788). A scan
//! runs a fragment of the asking statement's plan. A get finds rows by
//! their primary keys, a fetch by their ids. A write inserts rows, and
//! changes or deletes the rows of primary keys or ids, with their index
//! entries, as a local statement's
//! row writes do (`txn/write.rs`), each refused as a local one would be,
//! as by a key taken. A branch reads and writes only as its authorization
//! identifier and role may.

use std::sync::Arc;

use crate::catalog::{IndexDesc, QualifiedName, Who, applicable};
use crate::db::session::TransactionMode;
use crate::db::{Session, State};
use crate::error::{Code, Result, SqlError};
use crate::exec::Db;
use crate::exec::RowIter;
use crate::index::Probe;
use crate::physical::{Plan, Watch};
use crate::span::BranchLink;
use crate::span::bounds::{Bounds, State as RangeState};
use crate::span::branches::Batch;
use crate::span::keys::{Interval, Keyed};
use crate::span::remote::INSERTED;
use crate::span::wire::{Change, Matched, Message, Open, RowsOut, Scan};
use crate::storage::{Row, RowId, row_id_of};
use crate::txn::Txn;
use crate::value::Value;
use crate::value::codec::put_row;

/// An error of a branch's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3788: {why}"))
}

/// The error of a branch not allowed `what` on `table`.
fn not_allowed(what: &str, table: &QualifiedName) -> SqlError {
    SqlError::new(Code::Privilege, format!("[EXTENSION] RULES.md D3788: no {what} privilege on {}.{}", table.auth, table.ident))
}

impl Session {
    /// Makes its next transaction's isolation level `level`, as SET
    /// TRANSACTION does, and begins it, its place in its range's bounds
    /// lock taken as `bounded` says (RULES.md D3789).
    pub(super) fn branch_level(&self, level: crate::ast::IsolationLevel, bounded: crate::span::gate::Bounded) -> Result<()> {
        if self.transaction().is_some() {
            return Err(refused("a branch begins with no transaction"));
        }
        self.next.set(Some(TransactionMode::of(level)));
        self.inner.borrow_mut().origin.bounded = bounded;
        // A branch writes the rows it is sent here, never on to another
        // range, so its transaction keeps no branches of its own.
        let call = self.enter()?;
        self.ensure_transaction(call.state()).spanned(|spanned| *spanned = None)
    }

    /// Begins a statement of the branch, which `branch_undo` undoes whole,
    /// noting in `named` the definitions staged by then. A branch reading
    /// at a snapshot for each statement takes a new one.
    pub(super) fn branch_mark(&self, named: &mut Named) -> Result<()> {
        let call = self.enter()?;
        let tx = self.ensure_transaction(call.state());
        named.staged = self.staged_count();
        tx.begin_statement(|| true).map(drop)
    }

    /// Undoes what the branch's statement did since its mark.
    pub(super) fn branch_undo(&self, named: &Named) -> Result<()> {
        let call = self.enter()?;
        let tx = self.ensure_transaction(call.state());
        let failure = refused("the statement failed where it ran");
        let undone = call.state().fail_statement(&tx, &failure);
        // The definitions it staged too (RULES.md D3786).
        let cancelled = if self.staged_count() > named.staged { self.cancel_definitions(&tx, named.staged) } else { Ok(()) };
        undone.and(cancelled)
    }

    /// Runs the piece `scan` in the branch, sending its rows over `link`,
    /// then its count, or away if its range does not hold every key it
    /// reads (RULES.md D3774).
    pub(super) fn branch_scan(&self, open: &Open, scan: &Scan, link: &dyn BranchLink) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        if let Some(bounds) = st.jobs.ranging().bounds()
            && (bounds.state != RangeState::Serving || !bounds.keys.contains(&scan.keys))
        {
            return link.send(away_of(&bounds).encode());
        }
        let tx = self.ensure_transaction(st);
        let part = crate::spread::fragment::decode_spanned(&scan.fragment, st, scan.tag)?;
        for read in &part.tables {
            if !privileges(st, open, &read.name).0.select {
                return Err(not_allowed("SELECT", &read.name));
            }
            st.read_lock(&tx, &read.name)?;
        }
        let db = part.db(st);
        let rows = crate::exec::execute(part.plan.clone(), &db, tx.id);
        // [EXTENSION] Judged by the runtime filters sent with it (RULES.md D3774).
        let rows = crate::exec::judged_there(rows, &scan.told, &db)?;
        sent(st, rows, link)
    }

    /// \[EXTENSION\] Sends the rows a constraint's check asks, `asked`,
    /// each followed by its id, over `link`, then their count, or away if
    /// its range does not hold every key it reads (RULES.md D3785). Its
    /// reads are checked at commit at every isolation level, and need no
    /// privilege of the branch's user, as a check's do not.
    pub(super) fn branch_match(&self, asked: &Matched, link: &dyn BranchLink) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        if let Some(bounds) = st.jobs.ranging().bounds()
            && (bounds.state != RangeState::Serving || !bounds.keys.contains(&asked.keys))
        {
            return link.send(away_of(&bounds).encode());
        }
        let tx = self.ensure_transaction(st);
        tx.check_reads(true)?;
        let mut found = Vec::new();
        let read = st.each_row_matching(&tx, &asked.table, (&asked.columns, &asked.values), &mut |id, mut row| {
            row.push(crate::storage::located(id));
            found.push(row);
            Ok(std::ops::ControlFlow::Continue(()))
        });
        let unchecked = tx.check_reads(false);
        read.and(unchecked)?;
        sent(st, Box::new(found.into_iter().map(Ok)), link)
    }

    /// Sends the rows of `table` of each of `keys`, its primary key's
    /// values, each followed by its id, over `link`, then their count. Of
    /// a key its range does not hold it answers away and sends no row
    /// (RULES.md D3772).
    pub(super) fn branch_get(&self, open: &Open, table: &QualifiedName, keys: &[Row], link: &dyn BranchLink) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        if !privileges(st, open, table).0.select {
            return Err(not_allowed("SELECT", table));
        }
        if let (Some(bounds), Some(keyed)) = (st.jobs.ranging().bounds(), st.catalog.table(table).and_then(Keyed::of)) {
            for key in keys {
                if !bounds.holds(&keyed.key_of(key)?) {
                    return link.send(away_of(&bounds).encode());
                }
            }
        }
        st.read_lock(&tx, table)?;
        let mut found = Vec::new();
        for key in keys {
            if let Some((id, mut row)) = located(st, &tx, table, key)? {
                row.push(crate::storage::located(id));
                found.push(row);
            }
        }
        sent(st, Box::new(found.into_iter().map(Ok)), link)
    }

    /// Makes `changes` to `table`, and answers with the rows changed, or
    /// with away if a row's key is not its range's, nothing then changed.
    /// The rows it inserts named by the asking node are noted in `named`.
    pub(super) fn branch_write(&self, open: &Open, table: &QualifiedName, changes: &[Change], named: &mut Named) -> Result<Message> {
        let call = self.enter()?;
        let st = call.state();
        // A branch changes definitions or rows, not both (RULES.md D3780).
        if self.inner.borrow().staged.is_some() {
            return Err(super::super::mixing());
        }
        let tx = self.ensure_transaction(st);
        // [EXTENSION] RULES.md D3789. A hand-off's branch writes the keys
        // handed, which its range does not hold yet, as the database's own.
        let handing = matches!(self.inner.borrow().origin.bounded, crate::span::gate::Bounded::Exempt);
        let (allowed, _) = privileges(st, open, table);
        if let Some(away) = away(st, table, changes)?.filter(|_| !handing) {
            return Ok(away);
        }
        let allowed = (!handing).then_some(&allowed);
        // Its changes find their rows by reading the table, which the
        // transaction joins first, as a get does, whatever change comes
        // first.
        st.read_lock(&tx, table)?;
        // A write is undone whole if any of its changes fails, as a row
        // stored before its index refused it would be left otherwise.
        let mark = tx.mark()?;
        let mut count = 0_u64;
        let mut written = Vec::new();
        let made = changes.iter().try_for_each(|change| {
            let (done, wrote) = make_change(st, (tx.as_ref(), table), (change, allowed), named)?;
            written.extend(wrote);
            count = count.saturating_add(u64::from(done));
            Ok(())
        });
        let made = made.and_then(|()| held_keys(st, &tx, table, &written));
        match made {
            Ok(()) => {
                tx.release_mark(mark);
                Ok(Message::Done(count))
            }
            Err(e) => Err(st.undo_to(&tx, mark, &e).err().unwrap_or(e)),
        }
    }

    /// Sends the rows of `table` the asking node names by `ids` over
    /// `link`, in order, a row of no values for one gone, then their count.
    pub(super) fn branch_fetch(
        &self,
        open: &Open,
        (table, ids): (&QualifiedName, &[u64]),
        named: &Named,
        link: &dyn BranchLink,
    ) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        if !privileges(st, open, table).0.select {
            return Err(not_allowed("SELECT", table));
        }
        st.read_lock(&tx, table)?;
        let mut found = Vec::with_capacity(ids.len());
        for name in ids {
            let row = named.held(st, &tx, table, *name)?.map(|id| st.storage_of(table)?.get(tx.id, id)).transpose()?.flatten();
            found.push(row.unwrap_or_default());
        }
        sent(st, Box::new(found.into_iter().map(Ok)), link)
    }
}

/// \[EXTENSION\] The rows a branch inserted that the asking node named
/// (`span/remote.rs`), by the names it gave them.
#[derive(Default)]
pub(super) struct Named {
    /// The row id of each name, by the name's count, none for a name not
    /// given or its row undone.
    ids: Vec<Option<RowId>>,
    /// How many changes of definitions the transaction staged as its
    /// statement running was marked, those an undo keeps.
    staged: usize,
}

impl Named {
    /// Notes that the row named `name` is row `id`.
    fn note(&mut self, name: u64, id: RowId) {
        let Ok(at) = usize::try_from(name & !INSERTED) else { return };
        if self.ids.len() <= at {
            self.ids.resize(at.saturating_add(1), None);
        }
        if let Some(slot) = self.ids.get_mut(at) {
            *slot = Some(id);
        }
    }

    /// The id of the row the asking node names `name` in `table`, if it
    /// is there as `tx` sees it: a row it inserted, or one of its own ids.
    fn held(&self, st: &Arc<State>, tx: &Txn, table: &QualifiedName, name: u64) -> Result<Option<RowId>> {
        let id = if name & INSERTED == 0 {
            Some(name)
        } else {
            usize::try_from(name & !INSERTED).ok().and_then(|at| self.ids.get(at).copied().flatten())
        };
        let Some(id) = id else { return Ok(None) };
        Ok(st.storage_of(table)?.get(tx.id, id)?.map(|_| id))
    }
}

/// The away a range of `bounds` answers: the ranges toward lower and
/// higher keys and the keys it holds, or its peer both ways and no keys
/// while keys move to or from it.
fn away_of(bounds: &Bounds) -> Message {
    match bounds.state {
        RangeState::Serving => Message::Away(bounds.below, bounds.above, bounds.keys.clone()),
        RangeState::Incoming | RangeState::Merging | RangeState::Forwarded => {
            Message::Away(bounds.peer, bounds.peer, Interval { low: bounds.keys.low.clone(), high: Some(bounds.keys.low.clone()) })
        }
    }
}

/// Away, if a row `changes` leave in `table` has a key the range does not
/// hold: the ranges toward lower and higher keys, or its peer both ways
/// while keys move to or from it, and the keys it holds (RULES.md D3772).
fn away(st: &State, table: &QualifiedName, changes: &[Change]) -> Result<Option<Message>> {
    let Some(bounds) = st.jobs.ranging().bounds() else { return Ok(None) };
    let Some(keyed) = st.catalog.table(table).and_then(Keyed::of) else { return Ok(None) };
    for change in changes {
        let (Change::Insert(row) | Change::InsertId(_, row) | Change::Update(_, row) | Change::UpdateId(_, row)) = change else { continue };
        if bounds.holds(&keyed.key(row)?) {
            continue;
        }
        return Ok(Some(away_of(&bounds)));
    }
    Ok(None)
}

/// Makes `change` to `table` in `tx`, refused if `allowed` does not let
/// it, none letting a hand-off's branch make any. A row it inserts named by the asking node is noted in `named`. It
/// gives whether it changed a row, and the row it wrote, if it wrote one.
fn make_change<'c>(
    st: &Arc<State>,
    (tx, table): (&Txn, &QualifiedName),
    (change, allowed): (&'c Change, Option<&crate::catalog::Actions>),
    named: &mut Named,
) -> Result<(bool, Option<&'c Row>)> {
    let needs = allowed.and_then(|allowed| match change {
        Change::Insert(_) | Change::InsertId(..) => allowed.insert.is_empty().then_some("INSERT"),
        Change::Update(..) | Change::UpdateId(..) => allowed.update.is_empty().then_some("UPDATE"),
        Change::Delete(_) | Change::DeleteId(_) => (!allowed.delete).then_some("DELETE"),
    });
    if let Some(what) = needs {
        return Err(not_allowed(what, table));
    }
    Ok(match change {
        Change::Insert(row) => {
            st.insert_row(tx, table, row)?;
            (true, Some(row))
        }
        Change::InsertId(name, row) => {
            named.note(*name, st.insert_row(tx, table, row)?);
            (true, Some(row))
        }
        Change::Update(key, row) => {
            let found = located(st, tx, table, key)?;
            let done = found.map(|(id, _)| st.update_row(tx, table, id, row)).transpose()?.is_some();
            (done, done.then_some(row))
        }
        Change::UpdateId(name, row) => {
            let found = named.held(st, tx, table, *name)?;
            let done = found.map(|id| st.update_row(tx, table, id, row)).transpose()?.is_some();
            (done, done.then_some(row))
        }
        Change::Delete(key) => {
            let found = located(st, tx, table, key)?;
            (found.map(|(id, _)| st.delete_row(tx, table, id)).transpose()?.is_some(), None)
        }
        Change::DeleteId(name) => {
            let found = named.held(st, tx, table, *name)?;
            (found.map(|id| st.delete_row(tx, table, id)).transpose()?.is_some(), None)
        }
    })
}

/// What the branch `open`'s authorization identifier and role may do on
/// `table`, never the writer's own.
fn privileges(st: &State, open: &Open, table: &QualifiedName) -> (crate::catalog::Actions, crate::catalog::Actions) {
    // The entries of a UNIQUE constraint are written for the constraint,
    // as an index is, whatever the user may do (RULES.md D3784).
    if let Some(entries) = st.catalog.table(table).filter(|_| crate::db::alter::entries::is_entries(table)) {
        return (crate::catalog::Actions::all(entries.columns.len()), crate::catalog::Actions::default());
    }
    let who = Who { auth: &open.auth, role: open.role.as_deref(), roles: st.catalog.roles() };
    applicable(st.catalog.as_ref(), who, table)
}

/// Sends `rows` over `link` in rows messages as large as `st`'s batch
/// lets them grow (CLUSTER.BATCH_BYTES, CLUSTER.BATCH_CHANGES), then their
/// count.
fn sent(st: &State, rows: RowIter, link: &dyn BranchLink) -> Result<()> {
    let batch = Batch::of(&st.settings);
    let (mut out, mut count) = (RowsOut::default(), 0_u64);
    for row in rows {
        out.push(&row?);
        count = count.saturating_add(1);
        let (bytes, changes) = out.size();
        if bytes >= batch.bytes || changes >= batch.changes {
            link.send(std::mem::take(&mut out).finished())?;
        }
    }
    if out.size().1 > 0 {
        link.send(out.finished())?;
    }
    link.send(Message::Done(count).encode())
}

/// The id and row of `table` whose primary key is `key`, as `tx` sees it,
/// read through the key's index so its read is the key's alone. Of a
/// table with no primary key, `key` is a whole row, and the first row
/// equal to it in every column is found, the table read whole.
///
/// # Errors
///
/// SQLCODE -910 if the table is gone, or its key's index; the read's.
pub(in crate::db) fn located(st: &Arc<State>, tx: &Txn, table: &QualifiedName, key: &Row) -> Result<Option<(RowId, Row)>> {
    let desc = st.catalog.table(table).ok_or_else(|| refused(&format!("no table {}.{}", table.auth, table.ident)))?;
    let degree = desc.columns.len();
    let mut rows: RowIter = if let Some(primary) = desc.primary_key() {
        let index = st
            .catalog
            .indexes(table)
            .into_iter()
            .find(|ix| ix.unique && ix.columns == primary && ix.expressions.is_empty())
            .ok_or_else(|| refused(&format!("no index of the primary key of {}.{}", table.auth, table.ident)))?;
        probed(st, tx, (table, degree), (index, key, true))
    } else {
        let plan = Plan::SeqScan {
            table: table.clone(),
            columns: (0..degree).collect(),
            rows: 0,
            cost: 1.0_f64,
            order: Vec::new(),
            backward: false,
            most: None,
            located: true,
            watch: Watch::default(),
        };
        let mut whole = Vec::new();
        put_row(&mut whole, key);
        let equal = move |row: &Row| {
            let mut bytes = Vec::new();
            put_row(&mut bytes, &row.get(..row.len().saturating_sub(1)).unwrap_or_default().to_vec());
            bytes == whole
        };
        let all = crate::exec::execute(plan, &Db::of(st), tx.id);
        Box::new(all.filter(move |row| row.as_ref().map_or(true, &equal)))
    };
    let Some(mut row) = rows.next().transpose()? else { return Ok(None) };
    let id = row.pop().as_ref().map(row_id_of).transpose()?.flatten().ok_or_else(|| refused("a row read with no id"))?;
    Ok(Some((id, row)))
}

/// The rows of `table`, of `degree` columns, whose key in `index` is
/// `key`, as `tx` sees them, each followed by its id if `located`.
fn probed(st: &Arc<State>, tx: &Txn, (table, degree): (&QualifiedName, usize), (index, key, located): (&IndexDesc, &Row, bool)) -> RowIter {
    let plan = Plan::IndexScan {
        table: table.clone(),
        index: index.name.clone(),
        method: index.method.clone(),
        probe: Probe::Prefix { equal: key.clone(), then: None },
        slots: Vec::new(),
        reverse: false,
        columns: (0..degree).collect(),
        detail: String::new(),
        est: 1.0_f64,
        cost: 1.0_f64,
        covering: false,
        located,
        decided: None,
        watch: Watch::default(),
    };
    crate::exec::execute(plan, &Db::of(st), tx.id)
}

/// \[EXTENSION\] Checks that each of `rows`, written to `table`, holds a
/// key of each of its unique indexes no other row holds [ISO/IEC
/// 9075:1992 §11.7 GR2], as a statement's end checks its UNIQUE and
/// PRIMARY KEY constraints. A key with a null is held by no row unless
/// its index holds nulls alike. The reads are checked at commit at every
/// isolation level, as a constraint's are, so two branches never both
/// commit a key.
///
/// # Errors
///
/// SQLCODE -201, SQLSTATE 23000, if another row holds a key; the reads'.
fn held_keys(st: &Arc<State>, tx: &Txn, table: &QualifiedName, rows: &[&Row]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let degree = st.catalog.table(table).map_or(0, |t| t.columns.len());
    let unique: Vec<&IndexDesc> = st.catalog.indexes(table).into_iter().filter(|ix| ix.unique && ix.expressions.is_empty()).collect();
    tx.check_reads(true)?;
    let checked = unique.iter().try_for_each(|ix| {
        rows.iter().try_for_each(|row| {
            let key: Row = ix.columns.iter().map(|&c| row.get(c).cloned().unwrap_or(Value::Null)).collect();
            if !ix.nulls && key.iter().any(|v| matches!(v, Value::Null)) {
                return Ok(());
            }
            let holders = probed(st, tx, (table, degree), (ix, &key, false)).take(2).collect::<Result<Vec<_>>>()?;
            if holders.len() > 1 {
                return Err(SqlError::new(
                    Code::Constraint,
                    format!("[ISO/IEC 9075:1992 §11.7 GR2] a second row of {}.{} holds the key of {}", table.auth, table.ident, ix.name),
                ));
            }
            Ok(())
        })
    });
    tx.check_reads(false)?;
    checked
}
