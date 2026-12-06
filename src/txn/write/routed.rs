//! \[EXTENSION\] (RULES.md D3775) The row writes of a statement of a
//! spanning database whose rows lie on other ranges. A row whose key its
//! own range does not hold is sent to the branch of the range that does
//! (`span/queued.rs`), and the statement is given an id naming it there
//! (`span/remote.rs`). A change of a row so named goes to its branch, and
//! a row whose new key leaves its range is deleted there and inserted
//! where the key goes, its id then naming it there, as a row of a
//! partition moves to the partition whose bounds hold its new key
//! (RULES.md D155). A row read by its id is read where it lies
//! (`row_at`).

use std::borrow::Cow;

use super::{How, Recheck, Write};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::span::branches::Spanned;
use crate::span::keys::Keyed;
use crate::span::queued::{Route, route};
use crate::span::remote::{is_remote, parts};
use crate::span::wire::{Change, Message};
use crate::storage::{Row, RowId};
use crate::txn::Txn;
use crate::txn::writing::Writing;
use crate::value::nested::held_whole;

/// The error of a transaction that keeps no branches, as one begun with
/// no session's user to open them as.
fn no_branches() -> SqlError {
    SqlError::new(Code::Api, "[EXTENSION] RULES.md D3775: a row of another range is written by a session's transaction alone")
}

/// \[EXTENSION\] Where `change_elsewhere` left a write.
enum Elsewhere {
    /// On its own range, for the write to be made here.
    Here,
    /// On another range, giving the row it replaced, none if it found
    /// none.
    Made(Option<Row>),
}

impl State {
    /// Makes `write` of row `id` once `check_written` lets it: on the range
    /// the row lies on or its new key takes it to, if another (RULES.md
    /// D3775), else here as `change_here` makes it.
    pub(super) fn change_row(
        &self,
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        (write, how): (Write<'_>, How),
        recheck: Option<Recheck<'_>>,
    ) -> Result<Option<Row>> {
        self.check_written(writing, &write)?;
        if let Elsewhere::Made(done) = self.change_elsewhere(tx, (writing, id), (&write, how))? {
            return Ok(done);
        }
        self.change_here(tx, (writing, id), (write, how), recheck)
    }

    /// \[EXTENSION\] Sends `row`, to be inserted into the table of
    /// `writing`, to the range its key goes to, and gives the id naming
    /// it there. None if its key is its own range's, or its transaction
    /// keeps no branches, as a branch's own does not, so it is inserted
    /// here.
    ///
    /// # Errors
    ///
    /// As `Spanned::queue`; those of reading a large object it holds.
    pub(crate) fn insert_elsewhere(&self, tx: &Txn, (table, keyed): (&QualifiedName, &Keyed), row: &Row) -> Result<Option<RowId>> {
        let ranging = self.jobs.ranging();
        let key = keyed.key(row)?;
        let Route::Range(range) = route(ranging, &key)? else { return Ok(None) };
        let row = held_whole(row)?.unwrap_or_else(|| row.clone());
        tx.spanned(|spanned| match spanned {
            Some(spanned) => spanned.queue(ranging, range, (table, key), Change::Insert(row)),
            None => Ok(None),
        })?
    }

    /// \[EXTENSION\] Makes `write` of row `id` of the table of `writing`,
    /// if the row lies on another range or its new key takes it to one,
    /// and gives the row it replaced. `Here` if the row stays on its own
    /// range, for the write to be made here.
    fn change_elsewhere(&self, tx: &Txn, (writing, id): (&Writing<'_>, RowId), (write, how): (&Write<'_>, How)) -> Result<Elsewhere> {
        if !is_remote(id) { self.leave_range(tx, (writing, id), (write, how)) } else { self.change_remote(tx, (writing, id), (write, how)) }
    }

    /// `change_elsewhere`'s work for row `id` of its own range, which
    /// leaves only if its new key is another's.
    fn leave_range(&self, tx: &Txn, (writing, id): (&Writing<'_>, RowId), (write, how): (&Write<'_>, How)) -> Result<Elsewhere> {
        let (Some(keyed), Write::Update(row)) = (&writing.span, write) else { return Ok(Elsewhere::Here) };
        let (ranging, table) = (self.jobs.ranging(), writing.table());
        let key = keyed.key(row)?;
        let Route::Range(range) = route(ranging, &key)? else { return Ok(Elsewhere::Here) };
        if tx.spanned(|s| s.is_none())? {
            return Ok(Elsewhere::Here);
        }
        let Some(old) = self.change_row(tx, (writing, id), (Write::Delete, How::Whole), None)? else { return Ok(Elsewhere::Made(None)) };
        let new = whole_of(writing, (&old, row), how);
        let new = held_whole(&new)?.unwrap_or(new);
        tx.spanned(|spanned| -> Result<()> {
            let spanned = spanned.as_mut().ok_or_else(no_branches)?;
            if let Some(moved) = spanned.queue(ranging, range, (table, key), Change::Insert(new))? {
                spanned.moved.insert(id, moved);
            }
            Ok(())
        })??;
        Ok(Elsewhere::Made(Some(old)))
    }

    /// `change_elsewhere`'s work for row `id` of another range, made on
    /// its branch, or deleted there and inserted where its new key goes.
    fn change_remote(&self, tx: &Txn, (writing, id): (&Writing<'_>, RowId), (write, how): (&Write<'_>, How)) -> Result<Elsewhere> {
        let (ranging, table) = (self.jobs.ranging(), writing.table());
        tx.spanned(|spanned| -> Result<Elsewhere> {
            let spanned = spanned.as_mut().ok_or_else(no_branches)?;
            let id = spanned.now_named(id);
            let Some(old) = read_remote(spanned, ranging, table, id)? else { return Ok(Elsewhere::Made(None)) };
            let (order, handle) = parts(id);
            let at = spanned.order.get(order).copied().ok_or_else(no_branches)?;
            let Write::Update(row) = write else {
                spanned.queue(ranging, at, (table, Vec::new()), Change::DeleteId(handle))?;
                return Ok(Elsewhere::Made(Some(old)));
            };
            let new = whole_of(writing, (&old, row), how);
            let new = held_whole(&new)?.unwrap_or(new);
            let key = writing.span.as_ref().map(|k| k.key(&new)).transpose()?.unwrap_or_default();
            match route(ranging, &key)? {
                Route::Range(range) if range == at => {
                    spanned.queue(ranging, at, (table, key), Change::UpdateId(handle, new))?;
                }
                Route::Range(range) => {
                    spanned.queue(ranging, at, (table, Vec::new()), Change::DeleteId(handle))?;
                    if let Some(moved) = spanned.queue(ranging, range, (table, key), Change::Insert(new))? {
                        spanned.moved.insert(id, moved);
                    }
                }
                Route::Here => {
                    return Err(SqlError::new(
                        Code::Api,
                        "[EXTENSION] RULES.md D3775: a row of another range moves to this range by a statement of a branch",
                    ));
                }
            }
            Ok(Elsewhere::Made(Some(old)))
        })?
    }

    /// \[EXTENSION\] Row `id` of `table` as `tx` sees it, wherever it lies:
    /// in its table's storage, or on the branch its id names. None if it
    /// is gone.
    ///
    /// # Errors
    ///
    /// As the storage's read, or the branch's.
    pub(crate) fn row_at(&self, tx: &Txn, table: &QualifiedName, id: RowId) -> Result<Option<Row>> {
        let ranging = self.jobs.ranging();
        if !is_remote(id) && !ranging.spans() {
            return self.storage_of(table)?.get(tx.id, id);
        }
        let found = tx.spanned(|spanned| -> Result<Option<Option<Row>>> {
            let Some(spanned) = spanned.as_mut() else { return Ok(None) };
            let id = spanned.now_named(id);
            if !is_remote(id) {
                return Ok(None);
            }
            read_remote(spanned, ranging, table, id).map(Some)
        })??;
        match found {
            Some(row) => Ok(row),
            None => self.storage_of(table)?.get(tx.id, id),
        }
    }
}

/// The row of remote id `id` of `table`, as the statement left it if it
/// keeps it, else as its branch reads it once every change queued is
/// sent.
fn read_remote(spanned: &mut Spanned, ranging: &crate::span::link::Ranging, table: &QualifiedName, id: RowId) -> Result<Option<Row>> {
    if let Some(row) = spanned.images.get(&id) {
        return Ok(Some(row.clone()));
    }
    spanned.flush(ranging)?;
    let (order, handle) = parts(id);
    let range = spanned.order.get(order).copied().ok_or_else(no_branches)?;
    let types = spanned.types.clone();
    let branch = spanned.branch(range)?;
    branch.mark()?;
    let answered = branch.ask(&Message::Fetch(table.clone(), vec![handle]), &types)?;
    Ok(answered.rows.into_iter().next().filter(|row| !row.is_empty()))
}

/// The whole row an update of `old` to `row` leaves, as `how` gives it: a
/// statement that said the columns it sets gives those alone, kept over
/// `old`.
fn whole_of(writing: &Writing<'_>, (old, row): (&Row, &Cow<'_, Row>), how: How) -> Row {
    match (how, writing.set_columns()) {
        (How::Set | How::Patch, Some(columns)) => {
            let mut whole = old.clone();
            for &c in columns.iter() {
                if let (Some(slot), Some(value)) = (whole.get_mut(c), row.get(c)) {
                    *slot = value.clone();
                }
            }
            whole
        }
        (How::Whole | How::Fold, _) | (How::Set | How::Patch, None) => row.clone().into_owned(),
    }
}
