//! A row's change by a transaction through the row store's trait methods
//! (`TableStorage::update`, `delete`, `write_newest`). Its version is
//! written, its zone widened, and its counts kept. The columns it kept are
//! noted too, whose index entries its version shares with the one it
//! replaced (RULES.md D443).

use std::sync::atomic::Ordering;

use super::Past;
use super::versions::give_back;
use crate::engine::rows::version::Version;
use crate::engine::rows::zones::Replaced;
use crate::engine::rows::{RowTable, no_row};
use crate::error::Result;
use crate::storage::{Patch, Row, RowId, TableStorage};
use crate::sync::lock_builtin;
use crate::txn::{NO_TRANSACTION, TxId};

impl RowTable {
    /// Makes row `id` `row` for `tx`, or deletes it with none, its newest
    /// committed version checked as `past` says. It answers the row it
    /// replaced, decoded from the version the write replaced, so the row is
    /// not read before it is written (RULES.md D417). It answers none
    /// outside a transaction.
    pub(in crate::engine::rows) fn write_over(&self, tx: TxId, id: RowId, row: Option<&Row>, past: Past) -> Result<Option<Row>> {
        let Some(row) = row else {
            let replaced = self.write_version(tx, id, None, past)?;
            let old = self.replaced(id, replaced.as_deref(), None);
            if let Some(buffer) = replaced {
                give_back(buffer);
            }
            self.widen_over(id, None, live(&old));
            self.counted.live.fetch_sub(1, Ordering::AcqRel);
            self.counted_change(tx);
            return old.map(|old| old.map(|(was, _)| was));
        };
        let (mut framed, pages) = self.encode_framed(id, row)?;
        let replaced = self.write_version(tx, id, Some(&mut framed), past).inspect_err(|_| self.free(&pages))?;
        let old = self.replaced(id, replaced.as_deref(), None);
        if let Some(buffer) = replaced {
            give_back(buffer);
        }
        self.widen_over(id, Some(row), live(&old));
        self.counted_change(tx);
        old.map(|old| old.map(|(was, _)| was))
    }

    /// \[DESIGN\] As `write_over` of a row made `row`, for a caller that
    /// reads only the columns `read` of the row replaced (RULES.md D875).
    /// It answers that row with those decoded and every other null, so an
    /// update pays only for the columns its statement uses of it. Its zone reads the columns
    /// it keeps from the version's bytes itself (`widen_past`).
    pub(in crate::engine::rows) fn write_over_reading(
        &self,
        tx: TxId,
        id: RowId,
        row: &Row,
        (past, read): (Past, &[usize]),
    ) -> Result<Option<Row>> {
        let (mut framed, pages) = self.encode_framed(id, row)?;
        let replaced = self.write_version(tx, id, Some(&mut framed), past).inspect_err(|_| self.free(&pages))?;
        let old = self.replaced(id, replaced.as_deref(), Some(read));
        let widened = self.widen_past(id, Some(row), replaced.as_deref());
        if let Some(buffer) = replaced {
            give_back(buffer);
        }
        self.counted_change(tx);
        widened.and(old).map(|old| old.map(|(was, _)| was))
    }

    /// \[DESIGN\] `TableStorage::replace_set` (RULES.md D875). Row `id` is
    /// made `row` by `tx`, and the row it replaced is given with only its
    /// columns `read` decoded. A deletion, and a write outside any
    /// transaction, which reads the row before it writes, give it whole as
    /// `replace` does. With a `patch`, `row` holds the values of the
    /// columns set alone, and the record is made of the one it replaces
    /// (`mvcc/patch.rs`, D916).
    pub(in crate::engine::rows) fn replace_reading(
        &self,
        tx: TxId,
        id: RowId,
        row: Option<&Row>,
        (patch, read): (Option<Patch<'_>>, &[usize]),
    ) -> Result<Row> {
        let (Some(new), true) = (row, tx != NO_TRANSACTION) else {
            let whole = row.zip(patch).map(|(new, mut patch)| patch.whole(self, tx, id, new)).transpose()?;
            return TableStorage::replace(self, tx, id, whole.as_ref().or(row));
        };
        match patch {
            Some(patch) => self.replace_patching(tx, id, new, (patch, read)),
            None => self.write_over_reading(tx, id, new, (Past::Snapshot, read))?.map_or_else(|| no_row(id), Ok),
        }
    }

    /// As `write_over`, for a caller that does not read the row replaced.
    /// Of that row only the columns its zone keeps are decoded, none of a
    /// table whose zones keep none (`widen_past`, RULES.md D835).
    pub(in crate::engine::rows) fn write_unread(&self, tx: TxId, id: RowId, row: Option<&Row>, past: Past) -> Result<()> {
        let replaced = match row {
            Some(row) => {
                let (mut framed, pages) = self.encode_framed(id, row)?;
                self.write_version(tx, id, Some(&mut framed), past).inspect_err(|_| self.free(&pages))?
            }
            None => self.write_version(tx, id, None, past)?,
        };
        let widened = self.widen_past(id, row, replaced.as_deref());
        if let Some(buffer) = replaced {
            give_back(buffer);
        }
        if row.is_none() {
            self.counted.live.fetch_sub(1, Ordering::AcqRel);
        }
        self.counted_change(tx);
        widened
    }

    /// `TableStorage::restore`. Row `id` is made live again as `row` by
    /// `tx`, under its old id, inserted if it has no version, else written
    /// over its deletion.
    pub(in crate::engine::rows) fn restore_version(&self, tx: TxId, id: RowId, row: &Row) -> Result<()> {
        self.next.fetch_max(id.saturating_add(1), Ordering::SeqCst);
        // A thread's block may hold the id, so blocks are taken past it from here on.
        self.blocks.clear();
        self.reserve_past(id)?;
        let (mut framed, pages) = self.encode_framed(id, row)?;
        let restored = match self.insert_version(tx, id, &mut framed) {
            Ok(true) => {
                self.counted.live.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
            Ok(false) => self.write_version(tx, id, Some(&mut framed), Past::Snapshot).map(|_| ()),
            Err(e) => Err(e),
        };
        restored.inspect_err(|_| self.free(&pages))?;
        self.zones.widen(id, Some(row), Replaced::Unknown);
        Ok(())
    }

    /// Notes `unchanged` on `tx`'s last change, if it replaced a version of
    /// row `id`, and answers the columns noted. They are none for a change
    /// already spilled, or another's, whose entries are then each version's
    /// own (`TableStorage::keep_entries`).
    pub(in crate::engine::rows) fn keep_columns(&self, tx: TxId, id: RowId, unchanged: u64) -> u64 {
        if tx == NO_TRANSACTION || unchanged == 0 {
            return 0;
        }
        let Ok(open) = self.open_of(tx) else { return 0 };
        let mut open = lock_builtin(&open);
        let replaced = |c: &&mut super::Change| c.id == id && !c.made && (c.before.is_some() || c.appended.is_some());
        let Some(change) = open.changes.last_mut().filter(replaced) else { return 0 };
        change.unchanged = unchanged;
        unchanged
    }

    /// The row of `replaced`, the version of row `id` a write replaced, if
    /// it found one, and whether that version is a deletion. Its values out
    /// of line are freed only as the transaction ends, so they are still
    /// there to read. It is decoded once, for the write's caller and its
    /// zone alike (RULES.md D835), with only the columns `read` if given.
    pub(super) fn replaced(&self, id: RowId, replaced: Option<&[u8]>, read: Option<&[usize]>) -> Result<Option<(Row, bool)>> {
        let decoded = |bytes| {
            let version = Version::parse(bytes)?;
            Ok((self.decode(id, version.record, read)?, version.deleted))
        };
        replaced.map(decoded).transpose()
    }
}

/// Of the row a write replaced, as `RowTable::replaced` decoded it, the
/// values its zone is widened over. They are none of a deletion, or of a
/// version not read.
fn live(old: &Result<Option<(Row, bool)>>) -> Option<&Row> {
    old.as_ref().ok()?.as_ref().filter(|(_, deleted)| !deleted).map(|(row, _)| row)
}
