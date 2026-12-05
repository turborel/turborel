//! \[EXTENSION\] What a branch does on its range (RULES.md D3788). A scan
//! runs a fragment of the asking statement's plan. A get finds rows by
//! their primary keys. A write inserts rows, and changes or deletes the
//! rows of primary keys, with their index entries, as a local statement's
//! row writes do (`txn/write.rs`), each refused as a local one would be,
//! as by a key taken. A branch reads and writes only as its authorization
//! identifier and role may.

use std::sync::Arc;

use crate::catalog::{QualifiedName, Who, applicable};
use crate::db::session::TransactionMode;
use crate::db::{Session, State};
use crate::error::{Code, Result, SqlError};
use crate::exec::Db;
use crate::index::Probe;
use crate::physical::{Plan, Watch};
use crate::span::BranchLink;
use crate::span::wire::{Change, Message, Open};
use crate::storage::{Row, RowId, row_id_of};
use crate::txn::Txn;

/// \[DESIGN\] The most rows a rows message of a branch carries.
const BATCH: usize = 1024;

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
    /// TRANSACTION does.
    pub(super) fn branch_level(&self, level: crate::ast::IsolationLevel) -> Result<()> {
        if self.transaction().is_some() {
            return Err(refused("a branch begins with no transaction"));
        }
        self.next.set(Some(TransactionMode::of(level)));
        Ok(())
    }

    /// Begins a statement of the branch, which `branch_undo` undoes whole.
    /// A branch reading at a snapshot for each statement takes a new one.
    pub(super) fn branch_mark(&self) -> Result<()> {
        let call = self.enter()?;
        let tx = self.ensure_transaction(call.state());
        tx.begin_statement(|| true).map(drop)
    }

    /// Undoes what the branch's statement did since its mark.
    pub(super) fn branch_undo(&self) -> Result<()> {
        let call = self.enter()?;
        let tx = self.ensure_transaction(call.state());
        let failure = refused("the statement failed where it ran");
        call.state().fail_statement(&tx, &failure)
    }

    /// Runs the fragment `bytes` in the branch, sending its rows over
    /// `link`, then its count.
    pub(super) fn branch_scan(&self, open: &Open, bytes: &[u8], link: &dyn BranchLink) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        let part = crate::spread::fragment::decode(bytes, st)?;
        for read in &part.tables {
            if !privileges(st, open, &read.name).0.select {
                return Err(not_allowed("SELECT", &read.name));
            }
            st.read_lock(&tx, &read.name)?;
        }
        let rows = crate::exec::execute(part.plan.clone(), &part.db(st), tx.id);
        sent(rows, link)
    }

    /// Sends the rows of `table` of each of `keys`, its primary key's
    /// values, over `link`, then their count.
    pub(super) fn branch_get(&self, open: &Open, table: &QualifiedName, keys: &[Row], link: &dyn BranchLink) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        if !privileges(st, open, table).0.select {
            return Err(not_allowed("SELECT", table));
        }
        st.read_lock(&tx, table)?;
        let mut found = Vec::new();
        for key in keys {
            if let Some((_, row)) = located(st, &tx, table, key)? {
                found.push(row);
            }
        }
        sent(Box::new(found.into_iter().map(Ok)), link)
    }

    /// Makes `changes` to `table`, and gives the rows changed.
    pub(super) fn branch_write(&self, open: &Open, table: &QualifiedName, changes: &[Change]) -> Result<u64> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        let (allowed, _) = privileges(st, open, table);
        // A write is undone whole if any of its changes fails, as a row
        // stored before its index refused it would be left otherwise.
        let mark = tx.mark()?;
        let mut changed = 0_u64;
        let made = changes.iter().try_for_each(|change| {
            let done = match change {
                Change::Insert(row) => {
                    if allowed.insert.is_empty() {
                        return Err(not_allowed("INSERT", table));
                    }
                    st.insert_row(&tx, table, row).map(|_| true)?
                }
                Change::Update(key, row) => {
                    if allowed.update.is_empty() {
                        return Err(not_allowed("UPDATE", table));
                    }
                    let found = located(st, &tx, table, key)?;
                    found.map(|(id, _)| st.update_row(&tx, table, id, row)).transpose()?.is_some()
                }
                Change::Delete(key) => {
                    if !allowed.delete {
                        return Err(not_allowed("DELETE", table));
                    }
                    let found = located(st, &tx, table, key)?;
                    found.map(|(id, _)| st.delete_row(&tx, table, id)).transpose()?.is_some()
                }
            };
            changed = changed.saturating_add(u64::from(done));
            Ok(())
        });
        match made {
            Ok(()) => {
                tx.release_mark(mark);
                Ok(changed)
            }
            Err(e) => Err(st.undo_to(&tx, mark, &e).err().unwrap_or(e)),
        }
    }
}

/// What the branch `open`'s authorization identifier and role may do on
/// `table`, never the writer's own.
fn privileges(st: &State, open: &Open, table: &QualifiedName) -> (crate::catalog::Actions, crate::catalog::Actions) {
    let who = Who { auth: &open.auth, role: open.role.as_deref(), roles: st.catalog.roles() };
    applicable(st.catalog.as_ref(), who, table)
}

/// Sends `rows` over `link` in batches, then their count.
fn sent(rows: crate::exec::RowIter, link: &dyn BranchLink) -> Result<()> {
    let (mut batch, mut count) = (Vec::new(), 0_u64);
    for row in rows {
        batch.push(row?);
        count = count.saturating_add(1);
        if batch.len() == BATCH {
            link.send(Message::Rows(std::mem::take(&mut batch)).encode())?;
        }
    }
    if !batch.is_empty() {
        link.send(Message::Rows(batch).encode())?;
    }
    link.send(Message::Done(count).encode())
}

/// The id and row of `table` whose primary key is `key`, as `tx` sees it,
/// read through the key's index so its read is the key's alone.
///
/// # Errors
///
/// SQLCODE -910 if the table has no primary key, or its index is gone;
/// the read's.
pub(super) fn located(st: &Arc<State>, tx: &Txn, table: &QualifiedName, key: &Row) -> Result<Option<(RowId, Row)>> {
    let desc = st.catalog.table(table).ok_or_else(|| refused(&format!("no table {}.{}", table.auth, table.ident)))?;
    let degree = desc.columns.len();
    let primary =
        desc.primary_key().ok_or_else(|| refused(&format!("{}.{} has no primary key to find a row by", table.auth, table.ident)))?;
    let index = st
        .catalog
        .indexes(table)
        .into_iter()
        .find(|ix| ix.unique && ix.columns == primary && ix.expressions.is_empty())
        .ok_or_else(|| refused(&format!("no index of the primary key of {}.{}", table.auth, table.ident)))?;
    let plan = Plan::IndexScan {
        table: table.clone(),
        index: index.name.clone(),
        method: index.method.clone(),
        probe: Probe::Prefix { equal: key.clone(), then: None },
        slots: Vec::new(),
        reverse: false,
        columns: (0..degree).collect(),
        detail: String::new(),
        est: 1.0,
        cost: 1.0,
        covering: false,
        located: true,
        decided: None,
        watch: Watch::default(),
    };
    let mut rows = crate::exec::execute(plan, &Db::of(st), tx.id);
    let Some(mut row) = rows.next().transpose()? else { return Ok(None) };
    let id = row.pop().as_ref().map(row_id_of).transpose()?.flatten().ok_or_else(|| refused("a row read with no id"))?;
    Ok(Some((id, row)))
}
