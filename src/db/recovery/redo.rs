//! \[DESIGN\] Recovery's redo and undo of one row change (RULES.md D25),
//! and how a following database keeps the history of what it replays
//! (RULES.md D1502).
//!
//! Recovery at open has no reader. It writes each change it redoes or
//! undoes outright, committed before every snapshot (`TableStorage::apply`).
//! A following database has readers while it replays. Of a table whose
//! engine keeps history (`TableStorage::history`), it writes each
//! change a committed transaction made as a version stamped with the
//! timestamp the primary committed it at, over the version it replaces,
//! which it keeps for the snapshots before (`History::apply_at`). No
//! snapshot reads it until the covered timestamp passes that timestamp
//! (`txn/followed/covered.rs`). It undoes nothing, as it applies a
//! transaction's changes only once its commit record is read, and only
//! those that stand. The versions replaced are collected, with their index
//! entries, once no snapshot reads them, as a primary's are. So its index
//! entries are mended by adding each row's entry under its key now, and no
//! entry of an image is taken back (`State::mend_followed`).

use super::changes::{RowChange, Touched, decode_change};
use super::{Analysis, current};
use crate::catalog::IndexDesc;
use crate::db::{Database, State};
use crate::error::Result;
use crate::storage::TableStorage;
use crate::txn::{Persistence, Timestamp};

impl Database {
    /// Redoes `change`, which stands, and says whether it did. It redoes it
    /// if its table's engine is recovered from the log and its pages lack
    /// it or hold it unstamped. It redoes it too if the engine makes its own
    /// writes durable but may not have been told it committed. If
    /// `keeping`, a table keeping history keeps the version it replaces.
    pub(super) fn redo(&self, change: &RowChange, analysis: &Analysis, keeping: bool) -> Result<bool> {
        let st = self.snapshot()?;
        if !current(&st, change) {
            return Ok(false);
        }
        let storage = st.storage_of(&change.table)?;
        let durable = storage.durable_through();
        let committed_late = analysis.committed.get(&change.tx).is_some_and(|&at| at >= durable);
        let lacks = match storage.capabilities().persistence {
            Persistence::Logged => change.lsn >= durable || committed_late,
            // Its commit may have been in doubt, never told the engine.
            Persistence::Forced => true,
            Persistence::External | Persistence::None => false,
        };
        if !lacks {
            return Ok(false);
        }
        let at = kept_at(&**storage, analysis, change, keeping);
        match (change.group.as_ref(), at) {
            (Some((_, extent)), Some(at)) => storage.loading().map_or(Ok(()), |l| l.redo_group_at(change.row, extent, at))?,
            (Some((_, extent)), None) => storage.loading().map_or(Ok(()), |l| l.redo_group(change.row, extent))?,
            (None, Some(at)) => storage
                .history()
                .map_or_else(|| storage.apply(change.row, change.after.clone()), |h| h.apply_at(change.row, change.after.clone(), at))?,
            (None, None) => storage.apply(change.row, change.after.clone())?,
        }
        Ok(true)
    }

    /// Undoes `change`, which does not stand, if its table's engine may hold
    /// it without its undo. Says whether it did. If `keeping`, a table
    /// keeping history never held it, so nothing is undone.
    pub(super) fn undo(&self, change: &RowChange, analysis: &Analysis, keeping: bool) -> Result<bool> {
        let st = self.snapshot()?;
        if !current(&st, change) {
            return Ok(false);
        }
        let storage = st.storage_of(&change.table)?;
        if keeping && storage.history().is_some() {
            return Ok(false);
        }
        let undone_at = analysis.undone_at(change);
        let holds = match storage.capabilities().persistence {
            Persistence::Forced => undone_at.is_none(),
            Persistence::Logged => undone_at.is_none_or(|at| at >= storage.durable_through()),
            Persistence::External | Persistence::None => false,
        };
        // A load's group is redone only if it stands, so never undone.
        if holds && change.group.is_none() {
            storage.apply(change.row, change.before.clone())?;
        }
        Ok(holds)
    }
}

/// The timestamp the change `change` is kept at, if `keeping` and its
/// table keeps history: that of its transaction's commit.
fn kept_at(storage: &dyn TableStorage, analysis: &Analysis, change: &RowChange, keeping: bool) -> Option<Timestamp> {
    if !keeping || storage.history().is_none() {
        return None;
    }
    analysis.committed_at(change.tx)
}

impl State {
    /// Makes every index hold the entry of each row a following database's
    /// replay touched, under its key now. The entries of the images of a
    /// table keeping history stay for the versions that still hold them,
    /// until collection takes them back. Of any other table they are taken
    /// back first, as `mend_indexes` takes them.
    pub(in crate::db) fn mend_followed(&self, touched: &mut Touched) -> Result<()> {
        let types = self.types.clone();
        // [DESIGN] RULES.md D1584. An index whose structure is logged
        // takes its primary's changes, so is not mended.
        let mended = |ix: &IndexDesc| !self.index_of(&ix.name).is_ok_and(|i| i.logs_structure());
        touched.visit(&|record| decode_change(record, &types), &mut |change| {
            let keeps = self.storage_of(&change.table).is_ok_and(|s| s.history().is_some());
            if keeps { Ok(()) } else { self.take_back_images(change, &mended) }
        })?;
        touched.visit(&|record| decode_change(record, &types), &mut |change| self.restore_entry(change, &mended))
    }
}
