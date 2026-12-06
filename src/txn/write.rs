//! The row writes of the data-changing statements [X3.135-1986 §8.4, §8.5,
//! §8.7, §8.11, §8.12]. Each changes a row and its index entries together,
//! and logs what undoes it for the coordinator [X3.135-1986 §4.16, §7.3
//! GR3b i].

use std::borrow::Cow;
use std::sync::Arc;

use super::UndoEntry;
use super::writing::Writing;
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::db::write::system_time::{Changed, Stamp};
use crate::error::{Code, Result, SqlError, fail};
use crate::log::record::{put_delete_record, put_update_record, put_update_record_image, put_update_record_of};
use crate::storage::{AfterImage, Patch, Row, RowId};
use crate::txn::{Concurrency, LockWait, Timestamp, TxId, Txn, Undo, Wrote};
use crate::value::Value;
use escrowed::Guarded;

mod entries;
#[cfg(feature = "test-hooks")]
pub use entries::on_row_logged;
#[cfg(feature = "test-hooks")]
pub(crate) use entries::row_logged;
mod escrowed;
mod noted;
mod rehint;
mod routed;

/// What a writer refused does next (RULES.md D442, D747).
enum Next {
    /// Waits for the open transaction that changed the row.
    Wait(TxId),
    /// Tries its write again.
    Again,
    /// Is refused. The row changed since its snapshot, and it rechecks
    /// nothing.
    Refused,
    /// Rechecks its search condition over the row's newest committed
    /// version, of this stamp, none if deleted.
    Over(Timestamp, Option<Row>),
}

/// How a row's change is made.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    /// As its statement gives it, the row replaced read whole.
    Whole,
    /// Applying the increments reserved on the row (RULES.md D452).
    Fold,
    /// By a statement that said the columns it sets, which reads no other
    /// of the row replaced (RULES.md D875).
    Set,
    /// As `Set`, its row holding the values of the columns set and of
    /// those its table's index keys read, and no other (RULES.md D917).
    Patch,
}

impl How {
    /// Whether its statement said the columns it sets.
    fn set(self) -> bool {
        match self {
            How::Set | How::Patch => true,
            How::Whole | How::Fold => false,
        }
    }

    /// As a write of `writing` is made. A fold told the columns its
    /// increments add to is made as a statement that said them (RULES.md
    /// D923).
    fn told(self, writing: &Writing<'_>) -> How {
        if self == How::Fold && writing.set_columns().is_some() { How::Set } else { self }
    }
}

impl State {
    /// [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §4.11] Checks that a row
    /// `write` gives `table` holds in each registered geometry column a
    /// value of the column's system (`geometry::registered`). \[EXTENSION\]
    /// Of a partition, it checks the row is one its bounds hold.
    fn check_written(&self, writing: &Writing<'_>, write: &Write<'_>) -> Result<()> {
        // Nothing is registered beside any table, so no row is looked at.
        if !writing.checked {
            return Ok(());
        }
        let table = writing.table();
        match write {
            Write::Update(row) => {
                crate::geometry::registered::check_row(&*self.catalog, table, row)?;
                // [EXTENSION] a row whose key leaves its partition is moved
                // by its statement, never written there (RULES.md D155).
                if self.catalog.partitioning().is_empty() { Ok(()) } else { self.check_holds(table, row) }
            }
            Write::Delete => Ok(()),
        }
    }

    /// [X3.135-1986 §8.11, §8.12] Replaces row `id` with `row`, as `insert_row`
    /// inserts, waiting for a transaction changing it to end (RULES.md D28).
    pub(crate) fn update_row(&self, tx: &Txn, table: &QualifiedName, id: RowId, row: &Row) -> Result<()> {
        self.update_row_in(tx, &self.writing(table)?, id, row)
    }

    /// As `update_row`, of a row of the table of `writing` (RULES.md D872).
    pub(crate) fn update_row_in(&self, tx: &Txn, writing: &Writing<'_>, id: RowId, row: &Row) -> Result<()> {
        self.change_row(tx, (writing, id), (Write::Update(Cow::Borrowed(row)), How::Whole), None).map(|_| ())
    }

    /// [X3.135-1986 §8.4, §8.5] Deletes row `id`, as `update_row` replaces it.
    pub(crate) fn delete_row(&self, tx: &Txn, table: &QualifiedName, id: RowId) -> Result<()> {
        self.delete_row_in(tx, &self.writing(table)?, id)
    }

    /// As `delete_row`, of a row of the table of `writing` (RULES.md D872).
    pub(crate) fn delete_row_in(&self, tx: &Txn, writing: &Writing<'_>, id: RowId) -> Result<()> {
        self.change_row(tx, (writing, id), (Write::Delete, How::Whole), None).map(|_| ())
    }

    /// As `update_row` with `row`, or `delete_row` with none. Of a row
    /// another transaction changed after a READ COMMITTED statement's
    /// snapshot, the version committed then is written over instead, as
    /// `recheck` says (RULES.md D29). It returns the row it replaced, or
    /// none if it was left alone.
    pub(crate) fn rewrite_row(
        &self,
        tx: &Txn,
        (table, id): (&QualifiedName, RowId),
        row: Option<&Row>,
        recheck: Recheck<'_>,
    ) -> Result<Option<Row>> {
        self.rewrite_row_in(tx, (&self.writing(table)?, id), row, recheck)
    }

    /// As `rewrite_row`, of a row of the table of `writing` (RULES.md D872).
    pub(crate) fn rewrite_row_in(
        &self,
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        row: Option<&Row>,
        recheck: Recheck<'_>,
    ) -> Result<Option<Row>> {
        let write = row.map_or(Write::Delete, |row| Write::Update(Cow::Borrowed(row)));
        self.change_row(tx, (writing, id), (write, How::Whole), Some(recheck))
    }

    /// \[DESIGN\] As `rewrite_row_in` with `row`, of a statement that told
    /// `writing` the columns it sets (`Writing::setting`), and reads of the
    /// row replaced none but those `writing` reads (RULES.md D875). The
    /// row replaced holds those columns, and null in every other where its
    /// table's engine read them alone (`Writing::sparse`). It is the whole
    /// row where the write was made over a version rechecked.
    pub(crate) fn rewrite_row_set(
        &self,
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        row: &Row,
        recheck: Recheck<'_>,
    ) -> Result<Option<Row>> {
        self.change_row(tx, (writing, id), (Write::Update(Cow::Borrowed(row)), How::Set), Some(recheck))
    }

    /// \[DESIGN\] As `rewrite_row_set`, of a statement whose `row` holds
    /// the values of the columns it sets and of those `writing` names
    /// (`Writing::patched`), every other null (RULES.md D917). The write is
    /// told the columns set, and keeps every other column of the row as its
    /// table holds it. A version rechecked is written whole, from
    /// the row its recheck gives.
    pub(crate) fn rewrite_row_patch(
        &self,
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        row: &Row,
        recheck: Recheck<'_>,
    ) -> Result<Option<Row>> {
        if writing.patched().is_none() {
            return fail(Code::Api, format!("[DESIGN] a row of {} is not written by the columns set alone", writing.table()));
        }
        self.change_row(tx, (writing, id), (Write::Update(Cow::Borrowed(row)), How::Patch), Some(recheck))
    }

    /// \[DESIGN\] As `rewrite_row` with `row`, the increments reserved on
    /// row `id` applied as its transaction commits (RULES.md D452). It is
    /// not kept waiting by the reservations of others, whose increments add
    /// to the same columns as its own and are applied over it.
    ///
    /// \[DESIGN\] RULES.md D923. Of a `writing` told the columns the
    /// increments add to, the write is made as `rewrite_row_set`'s is.
    pub(crate) fn fold_row(&self, tx: &Txn, (writing, id): (&Writing<'_>, RowId), row: &Row, recheck: Recheck<'_>) -> Result<Option<Row>> {
        self.change_row(tx, (writing, id), (Write::Update(Cow::Borrowed(row)), How::Fold), Some(recheck))
    }

    /// Makes `write` of row `id`, tried again as long as another
    /// transaction's change refuses it and LOCKS.WAIT lets it wait. Once
    /// that transaction ends it is tried over the version it committed, if
    /// `recheck` is given and the transaction reads at a snapshot for each
    /// statement [ISO/IEC 9075:1992 §4.28]. It returns the row replaced, or
    /// none if the row was left alone.
    fn change_row(
        &self,
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        (mut write, mut how): (Write<'_>, How),
        mut recheck: Option<Recheck<'_>>,
    ) -> Result<Option<Row>> {
        let table = writing.table();
        self.check_written(writing, &write)?;
        // [EXTENSION] A row of another range, or one its key takes there,
        // is written there (RULES.md D3775).
        if (writing.span.is_some() || crate::span::remote::is_remote(id))
            && let Some(done) = self.change_elsewhere(tx, (writing, id), (&write, how))?
        {
            return Ok(done);
        }
        self.prepare_in(tx, writing)?;
        // [ISO/IEC 9075-2:2023 §15.14 GR10a] A row of a system-time period
        // is stamped, and of a system-versioned table is kept as it was.
        let stamp = if writing.stamped { self.stamp_of(tx, table)? } else { None };
        if let (Some(stamp), Write::Update(row)) = (&stamp, &mut write) {
            stamp.put(row.to_mut());
        }
        // The version it rechecked, and its turn behind the row's earlier
        // waiters (RULES.md D442).
        let (mut seen, mut tries, mut turn): (Option<(Timestamp, Row)>, usize, Option<super::row_waits::Turn>) = (None, 0, None);
        loop {
            self.keep_written(tx, (table, id), &mut write)?;
            let write_once = || {
                // After any wait for a lock, so a checkpoint never waits on a
                // waiter.
                let _gate = self.tx.gate.enter();
                Self::write_once(tx, (writing, id), (&write, stamp.as_ref(), how.told(writing)), seen.as_ref())
            };
            // [DESIGN] RULES.md D452. Not over the columns another
            // transaction's increments reserved guard, until it ends.
            let attempt = match Self::unreserved(tx, (writing, id), (&write, how == How::Fold), (&mut turn, write_once))? {
                Guarded::Written(attempt) => attempt,
                Guarded::Waited => continue,
            };
            // The turn is kept until the write is made or given up. A
            // write refused once as the waiter's snapshot is past is tried
            // again over the version committed, before the next waiter's.
            let e = match attempt {
                Ok((old, history)) => {
                    // [DESIGN] RULES.md D743. The row's line behind it moves here.
                    super::row_waits::Turn::hand_over(turn.as_ref(), tx, (table, id));
                    return self.written(tx, (old, history), stamp.as_ref()).map(Some);
                }
                Err(e) => e,
            };
            tries = tries.saturating_add(1);
            if !Self::waits(tx, writing, &e, tries) {
                return Err(self.refused(tx, table, id, e));
            }
            let check = recheck.as_mut().filter(|_| !tx.one_snapshot());
            let before = seen.take().map(|(at, _)| at);
            match self.next_unwritten(tx, (table, id), check.is_some(), &mut turn)? {
                Next::Wait(_) | Next::Again => {}
                Next::Refused => return Err(e),
                Next::Over(_, None) => return Ok(None),
                Next::Over(committed, Some(row)) => {
                    let Some(check) = check else { return Err(e) };
                    write = match check(&row)? {
                        Again::Update(row) => Write::Update(Cow::Owned(row)),
                        Again::Delete => Write::Delete,
                        Again::Skip => return Ok(None),
                    };
                    // The row its recheck gives is whole (RULES.md D917).
                    how = if how == How::Patch { How::Set } else { how };
                    // A recheck of a version newer than the last is no
                    // failed try (RULES.md D454).
                    if before != Some(committed) {
                        tries = 0;
                    }
                    seen = Some((committed, row));
                }
            }
        }
    }

    /// Makes each large object of the row `write` gives row `id` of `table`
    /// one the table keeps for it (`keep_lobs`). The row is copied only
    /// then, as an insert's is (`insert_row`), and any other is written as
    /// the statement holds it.
    fn keep_written(&self, tx: &Txn, (table, id): (&QualifiedName, RowId), write: &mut Write<'_>) -> Result<()> {
        let Write::Update(row) = write else { return Ok(()) };
        if !row.iter().any(Value::needs_keeping) {
            return Ok(());
        }
        self.keep_lobs(tx, table, Some(id), row.to_mut())
    }

    /// \[DESIGN\] RULES.md D454. What a writer refused at row `id` of
    /// `table` does next once no transaction is writing the row, waited
    /// for in `turn` (`next_after`). The row is looked at again after each
    /// wait, so a waiter goes from its wait straight to the version
    /// committed meanwhile.
    fn next_unwritten(
        &self,
        tx: &Txn,
        (table, id): (&QualifiedName, RowId),
        rechecks: bool,
        turn: &mut Option<super::row_waits::Turn>,
    ) -> Result<Next> {
        loop {
            match self.next_after(tx, (table, id), rechecks)? {
                Next::Wait(writer) => {
                    // [DESIGN] RULES.md D851. In its turn, overtaken by
                    // a writer that came while it was being woken.
                    *turn = match turn.take() {
                        Some(mine) => tx.overtaken(mine, (table, id), writer)?,
                        None => tx.wait_for_row((table, id), writer)?,
                    };
                }
                next @ (Next::Again | Next::Refused | Next::Over(..)) => return Ok(next),
            }
        }
    }

    /// Whether a writer refused by `e`, after `tries` refusals, waits and
    /// tries the row of the table of `writing` again.
    fn waits(tx: &Txn, writing: &Writing<'_>, e: &SqlError, tries: usize) -> bool {
        let waits = e.code == Code::Conflict && tx.lock_wait == LockWait::Wait && tries < MOST_CONFLICTS;
        waits && writing.caps.concurrency != Concurrency::Coordinator
    }

    /// What a writer refused at row `id` of `table` does next, its writer
    /// and stamp read with no older version (RULES.md D747); the row read
    /// only if it `rechecks`.
    fn next_after(&self, tx: &Txn, (table, id): (&QualifiedName, RowId), rechecks: bool) -> Result<Next> {
        let storage = self.storage_of(table)?;
        let (writer, committed) = storage.newest_writer(tx.id, id)?;
        if let Some(writer) = writer {
            return Ok(Next::Wait(writer));
        }
        // Its writer rolled back as this one looked.
        if committed <= tx.snapshot() {
            return Ok(Next::Again);
        }
        // [§4.28] Committed since its one snapshot, so what it read changed.
        // [DESIGN] RULES.md D441. Whether rechecked or refused, what it
        // tells rests on that commit.
        tx.depend(committed);
        if !rechecks {
            return Ok(Next::Refused);
        }
        let newest = storage.newest(tx.id, id)?;
        // Changed again as this one looked, so the write is tried again.
        if newest.writer.is_some() || newest.stamp != committed {
            return Ok(Next::Again);
        }
        Ok(Next::Over(committed, newest.row))
    }

    /// `e`, the refusal of a write of row `id` of `table`. A conflict is
    /// told once the commit it met, if one did, is durable (RULES.md D441).
    fn refused(&self, tx: &Txn, table: &QualifiedName, id: RowId, e: SqlError) -> SqlError {
        if e.code == Code::Conflict
            && let Ok((_, stamp)) = self.storage_of(table).and_then(|storage| storage.newest_writer(tx.id, id))
        {
            tx.depend(stamp);
        }
        e
    }

    /// Makes `write` of row `id` once, over the version `seen` if given,
    /// with its index entries and what undoes it. It returns the row it
    /// replaced, and the history it is kept in if `system`, of the table's
    /// system-time period, says it is [ISO/IEC 9075-2:2023 §15.14 GR10a
    /// iii].
    ///
    /// \[DESIGN\] RULES.md D875. Of a statement that said the columns it
    /// sets (`How::set`), the row replaced is read by those `writing`
    /// reads alone where its engine allows (`Writing::sparse`), and its
    /// log record is made of the columns set, never of the row replaced
    /// whole. D917. One whose row holds those columns alone tells its
    /// engine so, which keeps every other column as it holds it.
    fn write_once(
        tx: &Txn,
        (writing, id): (&Writing<'_>, RowId),
        (write, system, how): (&Write<'_>, Option<&Stamp>, How),
        seen: Option<&(Timestamp, Row)>,
    ) -> Result<(Row, Option<QualifiedName>)> {
        let (table, storage) = (writing.table(), writing.storage);
        let sparse = if how.set() { writing.sparse() } else { None };
        // RULES.md D917. A row of the columns set alone is written as one,
        // and its table gives the row after for its log record, in the
        // image this thread keeps from one update to the next.
        let mut image = KeptImage(sparse.filter(|_| how == How::Patch).map(|_| IMAGE.take()));
        // Borrowed. The engine encodes it, and the caller keeps it for its
        // index entries and its log record, with no copy made (RULES.md D417).
        let new = match write {
            Write::Update(row) => Some(&**row),
            Write::Delete => None,
        };
        // What the read that found the row noted of its leaf, before the
        // write notes where it put it (RULES.md D3717).
        let before = crate::engine::tree::hints::noted(id);
        // The row replaced, as the write found it, not read before it
        // (RULES.md D417). Of a system-time period it is read first, so the
        // period refuses the write before it is made.
        let (old, history) = match (seen, system) {
            (Some((stamp, row)), _) => {
                let history = Self::history_of(system, row)?;
                storage.write_newest(tx.id, id, new, *stamp)?;
                (row.clone(), history)
            }
            (None, Some(_)) => {
                let row = storage.get(tx.id, id)?.ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no row {id} in {table}")))?;
                let history = Self::history_of(system, &row)?;
                (storage.replace(tx.id, id, new)?, history)
            }
            (None, None) => match sparse {
                Some(sparse) => {
                    let (set, read) = (sparse.columns(), sparse.read());
                    let patch = image.0.as_mut().map(|image| Patch { set: &set, image });
                    let old = storage.replace_set(tx.id, id, new, (patch, &read))?;
                    Self::imaged(writing, image.0.as_ref(), new)?;
                    (old, None)
                }
                None => (storage.replace(tx.id, id, new)?, None),
            },
        };
        let set = if how.set() { writing.set_columns() } else { None };
        let logged = match write {
            Write::Update(row) => Self::updated(tx, (writing, id, before), (&old, row), (set.as_deref(), image.0.as_ref())),
            Write::Delete => Self::deleted(tx, writing, id, &old),
        };
        logged.map(|()| (old, history))
    }

    /// Checks that the table of `writing` gave `image`, if one was asked of
    /// it, as the image of a row of the width of `new`, the row it patched.
    /// An engine that took the patch and left its image is refused, not
    /// logged as a row of nothing.
    fn imaged(writing: &Writing<'_>, image: Option<&AfterImage>, new: Option<&Row>) -> Result<()> {
        match image.zip(new).filter(|(image, new)| image.parts().1 != new.len()) {
            Some(_) => fail(Code::Api, format!("[DESIGN] the engine of {} gave no image of the row it patched", writing.table())),
            None => Ok(()),
        }
    }

    /// The history `old`, a row about to be replaced, is kept in, if
    /// `system`, of its table's system-time period, says it is
    /// [ISO/IEC 9075-2:2023 §15.14 GR10a iii].
    fn history_of(system: Option<&Stamp>, old: &Row) -> Result<Option<QualifiedName>> {
        Ok(match system.map(|s| s.judge(old)).transpose()? {
            Some((Changed::Kept, history)) => history.cloned(),
            Some((Changed::InPlace, _)) | None => None,
        })
    }

    /// Of row `id` of the table of `writing` made `row` from `old`, records
    /// what undoes it, its log record and its index entries. Of a statement
    /// that said the columns it sets, `set`, `old` may hold the columns
    /// `writing` reads alone (RULES.md D875). Its record is then made of the
    /// columns set, the bytes a record of the rows whole would be, and its
    /// index entries are found by `Writing::kept_columns`, which reads
    /// no column the statement does not set. Where `row` too holds the
    /// columns set and its keys' alone, its record is made of `image`, the
    /// row after as its table gave it (D917).
    fn updated(
        tx: &Txn,
        (writing, id, before): (&Writing<'_>, RowId, Option<u64>),
        (old, row): (&Row, &Row),
        (set, image): (Option<&[usize]>, Option<&AfterImage>),
    ) -> Result<()> {
        let (table, caps) = (writing.table(), writing.caps);
        // [EXTENSION] Counted as the table's, its row changed (RULES.md D2681).
        writing.counted(Wrote::one_updated);
        if caps.undo == Undo::Log {
            tx.log(UndoEntry::Updated { table: table.clone(), storage: Arc::clone(writing.storage), id, old: old.clone() })?;
        }
        if Self::logs_changes(caps.persistence) {
            Self::log_row(tx, (writing, id, &[old, row]), |out, generation| match (image, set) {
                (Some(image), _) => put_update_record_image(out, tx.id, (table, generation), id, (old, image)),
                (None, Some(set)) => put_update_record_of(out, tx.id, (table, generation), id, (old, row, set)),
                (None, None) => put_update_record(out, tx.id, (table, generation), id, (old, row)),
            })?;
        }
        // An engine keeping versions keeps the old version's entries for
        // the readers that still see it, until the version is removed
        // (`TableStorage::gc`), each retired from the statistics an index
        // keeps (RULES.md D3082). The new version gets entries of its own,
        // but not of an index whose key reads only columns it kept, where
        // the two share one (RULES.md D443).
        let versions = caps.concurrency != Concurrency::Coordinator;
        let kept = if versions { Self::keep_entries(tx, (writing, id), (old, row)) } else { 0 };
        for entries in &writing.indexes {
            // RULES.md D92. An entry of one row's one version keeps
            // its key while the columns its expressions read are unchanged.
            if !versions && entries.ix.has_expressions() && entries.ix.unchanged(old, row) {
                continue;
            }
            if entries.columns != 0 && entries.columns & !kept == 0 {
                continue;
            }
            let entry = Self::entry_id(entries.partition, id)?;
            if versions {
                Self::index_retire_in(tx, entries, old, entry)?;
            } else {
                Self::index_remove_in(tx, entries, old, entry)?;
            }
            Self::index_add_in(tx, entries, row, entry)?;
        }
        Self::rehint_kept(writing, (id, before), row, kept)
    }

    /// RULES.md D443. Of row `id` of the table of `writing` made `row`
    /// from `old` by `tx`, the columns both hold alike of those its indexes
    /// read, noted by its storage on the change. It returns those it noted.
    fn keep_entries(tx: &Txn, (writing, id): (&Writing<'_>, RowId), (old, row): (&Row, &Row)) -> u64 {
        match writing.kept_columns(old, row) {
            0 => 0,
            kept => writing.storage.keep_entries(tx.id, id, kept),
        }
    }

    /// Of row `id` of the table of `writing`, `old`, deleted, as `updated`
    /// says.
    fn deleted(tx: &Txn, writing: &Writing<'_>, id: RowId, old: &Row) -> Result<()> {
        let (table, caps) = (writing.table(), writing.caps);
        // [EXTENSION] Counted as the table's, its row deleted (RULES.md D2681).
        writing.counted(Wrote::one_deleted);
        // An engine keeping versions keeps the deleted version's entries
        // until it is removed, retired, as for an update.
        let versions = caps.concurrency != Concurrency::Coordinator;
        let visited = if versions && !writing.retires { &[][..] } else { &writing.indexes[..] };
        for entries in visited {
            let entry = Self::entry_id(entries.partition, id)?;
            if versions {
                Self::index_retire_in(tx, entries, old, entry)?;
            } else {
                Self::index_remove_in(tx, entries, old, entry)?;
            }
        }
        if caps.undo == Undo::Log {
            tx.log(UndoEntry::Deleted { table: table.clone(), storage: Arc::clone(writing.storage), id, row: old.clone() })?;
        }
        if Self::logs_changes(caps.persistence) {
            Self::log_row(tx, (writing, id, &[old]), |out, generation| put_delete_record(out, tx.id, (table, generation), id, old))?;
        }
        Ok(())
    }
}

thread_local! {
    /// The image of the row after the last patch this thread wrote
    /// (RULES.md D917), its room kept for the next.
    static IMAGE: std::cell::Cell<AfterImage> = const { std::cell::Cell::new(AfterImage::new()) };
}

/// The image `IMAGE` kept, if a write took it. It goes back to `IMAGE` as
/// the write ends, whether it failed or not, so its room is kept.
struct KeptImage(Option<AfterImage>);

impl Drop for KeptImage {
    fn drop(&mut self) {
        if let Some(image) = self.0.take() {
            IMAGE.set(image);
        }
    }
}

/// A row's change as a statement writes it. Its row is borrowed from the
/// statement, and copied only if the write changes it, for a system-time
/// period's stamp, a value the table keeps apart, or a recheck's row.
enum Write<'a> {
    /// The row is replaced by this one.
    Update(Cow<'a, Row>),
    /// The row is deleted.
    Delete,
}

/// What a statement does with a row another transaction changed after its
/// snapshot, given the version that transaction committed (RULES.md D29).
pub(crate) enum Again {
    /// Changes it to this row, computed from that version.
    Update(Row),
    /// Deletes it.
    Delete,
    /// Leaves it, as its search condition no longer holds of it.
    Skip,
}

/// A statement's check of the version of a row another transaction
/// committed after its snapshot (`State::rewrite_row`).
pub(crate) type Recheck<'a> = &'a mut dyn FnMut(&Row) -> Result<Again>;

/// \[DESIGN\] How many times in a row a row's write is refused by another
/// transaction's change with no recheck of a newer version between,
/// before the statement is. It bounds only an engine whose answers
/// disagree, never a row in demand, so READ COMMITTED waits until its lock
/// timeout or a deadlock (RULES.md D454).
const MOST_CONFLICTS: usize = 64;
