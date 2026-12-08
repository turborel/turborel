//! \[EXTENSION\] The branches of transactions over ranges a log leaves
//! prepared, kept again (RULES.md D3776). A branch prepared waits for its
//! transaction's decision however its database goes down, as its vote
//! promised. Recovery reads its prepare record and no end, so it undoes
//! the branch as it undoes every transaction left open, and notes it with
//! the changes it made that stand (`Database::branches_left`). A database
//! promoted holds the records of a branch prepared on its old primary, and
//! replays them so too (`db/standby.rs`).
//!
//! Once the database serves, before any session runs, each branch is kept
//! again (`Database::keep_branches_again`). A transaction of its own
//! makes its changes again, a row it inserted inserted again under a
//! new id, and counts as having read the whole of each table the branch
//! joined, since what the branch read is not logged. That is more than it
//! read, so it refuses more than it must and never less. It then prepares
//! under the branch's name and hybrid time, as the branch did, and is kept
//! with its locks and versions as a branch prepared is. It prepares at
//! `KEPT_AGAIN`, so no other branch kept again is refused for it, as the
//! branches were ordered against each other as they first prepared.
//! Only once that prepare record is written and synced does an abort
//! record end its old transaction, so no later recovery keeps that one. A
//! failure before leaves the old prepare record standing, and the database
//! takes no change until it is opened again and keeps the branch again
//! from it. A branch prepared twice so, its old transaction never ended,
//! is kept from its later prepare record, and the earlier ends with it
//! (RULES.md D4239).
//!
//! It holds again, exclusively, each table and view the branch's
//! definitions make, alter or drop, as the branch held them first, so no
//! other transaction makes or changes one of those names while it waits
//! (RULES.md D4233).

use std::collections::HashMap;
use std::sync::Arc;

use super::analysis::Analysis;
use super::changes::{Changes, RowChange, decode_change};
use crate::catalog::QualifiedName;
use crate::db::{Database, Staged, State};
use crate::error::{Code, Result, SqlError};
use crate::index::Probe;
use crate::log::Lsn;
use crate::log::record::{Change, DropTarget, Record};
use crate::storage::Condition;
use crate::txn::branches::{Left, Redo};
use crate::txn::{LockMode, TxId};

impl Redo {
    /// `change` made again.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 for a load's group, which no branch keeps again.
    fn of(change: &RowChange) -> Result<Redo> {
        if change.group.is_some() {
            return Err(SqlError::new(
                Code::Unsupported,
                "[EXTENSION] RULES.md D3776: a branch prepared that loaded a group is not kept again",
            ));
        }
        let table = change.table.clone();
        Ok(match (&change.before, &change.after) {
            (None, Some(row)) => Redo::Insert(table, change.row, row.clone()),
            (Some(_), Some(row)) => Redo::Update(table, change.row, row.clone()),
            (_, None) => Redo::Delete(table, change.row),
        })
    }
}

/// The tables and views `change`, a definition a branch logged, makes,
/// alters or drops, which no other transaction may change while the branch
/// waits.
fn defined_names(change: &Change) -> Vec<QualifiedName> {
    let mut names = crate::db::ddl::renewed_by(change);
    if let Change::Drop { object: DropTarget::Table(name) | DropTarget::View(name), .. } = change {
        names.push(name.clone());
    }
    names
}

impl Database {
    /// The branches `open`, each prepared with no end in the log
    /// `analysis` read, with the changes of each in `changes` that stand
    /// but for the end, in order, and of each its changes of definitions
    /// in `defined`, as logged (RULES.md D3780).
    ///
    /// # Errors
    ///
    /// Reading `changes` back; as `Redo::of`.
    pub(super) fn branches_left(
        &self,
        changes: &mut Changes,
        analysis: &Analysis,
        open: Vec<(TxId, Lsn, Change)>,
        mut defined: HashMap<TxId, Vec<Change>>,
    ) -> Result<Vec<Left>> {
        let st = self.snapshot()?;
        let mut open = open;
        open.sort_by_key(|(_, lsn, _)| *lsn);
        let mut left: Vec<Left> = Vec::new();
        for (tx, _, change) in open {
            // An anchor's branch left undecided is rolled back, as its
            // coordinator is gone, and as an outcome asked of it is
            // presumed (`txn/branches/decided.rs`, RULES.md D3777).
            let Change::Prepared { name, time, joined, ranges, fellows } = change else { continue };
            if !ranges.is_empty() {
                continue;
            }
            let defined = defined.remove(&tx).unwrap_or_default();
            // [EXTENSION] RULES.md D4239. A branch kept again whose old
            // transaction's abort record was never written is prepared
            // twice. The later prepare is kept, and the earlier ended with it.
            let mut superseded = Vec::new();
            if let Some(at) = left.iter().position(|b| b.name == name) {
                let earlier = left.remove(at);
                superseded = earlier.superseded;
                superseded.push(earlier.tx);
            }
            left.push(Left { tx, name, time, joined, fellows, changes: Vec::new(), defined, superseded });
        }
        let decode = |record: &[u8]| decode_change(record, &st.types);
        changes.visit(&decode, &mut |change| {
            if let Some(branch) = left.iter_mut().find(|b| b.tx == change.tx)
                && analysis.kept_again(change)
            {
                branch.changes.push(Redo::of(change)?);
            }
            Ok(())
        })?;
        Ok(left)
    }

    /// \[EXTENSION\] Keeps again each branch the last log read left open,
    /// as the module's documentation says (RULES.md D3776).
    ///
    /// # Errors
    ///
    /// As `keep_again`, the database then taking no change.
    pub(in crate::db) fn keep_branches_again(&self) -> Result<()> {
        let st = self.snapshot()?;
        let kept = st.tx.branches.take_left().into_iter().try_for_each(|branch| {
            let name = String::from_utf8_lossy(&branch.name).into_owned();
            keep_again(&st, branch).map_err(|e| conflicting(e, &name))
        });
        if let Err(e) = &kept {
            // [EXTENSION] RULES.md D4239. The branches not kept again stand
            // in the log, so it takes no change until it is opened again
            // and reads them there.
            st.tx.stop_changes(e);
        }
        kept?;
        self.request_outcomes();
        Ok(())
    }
}

/// The error of the branch `name` refused a lock as it was kept again.
/// Only another branch kept again can hold one then, and two branches
/// prepared over the same names never stand in the log together, as a
/// branch lets its locks go only once its end is durable (RULES.md D4304).
/// So the log is told broken, and no outcome is guessed of either.
fn conflicting(e: SqlError, name: &str) -> SqlError {
    if e.code != Code::Conflict {
        return e;
    }
    SqlError::new(
        Code::Io,
        format!(
            "[EXTENSION] RULES.md D4304: the branch {name} kept again was refused a lock another branch kept again holds, so the log holds two branches prepared over the same names, which no log written ahead holds: {}",
            e.described()
        ),
    )
}

/// Keeps `branch` again, as `keep_branches_again` says. Its old
/// transaction, and any it superseded, are ended by abort records only
/// once its prepare record is written and synced, so a failure leaves
/// the branch prepared in the log for the next opening to keep again
/// (RULES.md D4239).
///
/// # Errors
///
/// A write's or the prepare's. The log's, if an abort record cannot
/// be appended.
fn keep_again(st: &Arc<State>, branch: Left) -> Result<()> {
    let tx = Arc::new(st.begin());
    // Its definitions first, logged again in its new transaction
    // and made anew, so its rows are made again in what they made,
    // as an ALTER TABLE's copy is (RULES.md D3780).
    for change in &branch.defined {
        tx.log_change(change.clone()).and_then(|()| tx.wrote_definitions())?;
    }
    for name in branch.defined.iter().flat_map(defined_names) {
        st.acquire_name(&tx, &name, LockMode::Exclusive)?;
    }
    let staged = if branch.defined.is_empty() { None } else { Some(Staged::logged(st, branch.defined)?) };
    let seen = staged.as_ref().map_or(st, Staged::state);
    let mut ids = HashMap::new();
    for redo in &branch.changes {
        match redo {
            Redo::Insert(table, id, row) => {
                ids.insert(*id, seen.insert_row(&tx, table, row)?);
            }
            Redo::Update(table, id, row) => seen.update_row(&tx, table, *ids.get(id).unwrap_or(id), row)?,
            Redo::Delete(table, id) => seen.delete_row(&tx, table, *ids.get(id).unwrap_or(id))?,
        }
    }
    let whole = Condition { columns: Vec::new(), probe: Probe::All };
    for table in &branch.joined {
        // A table dropped since was read by no transaction that
        // commits after it.
        if st.catalog.table(table).is_some() {
            st.read_lock(&tx, table)?;
            st.storage_of(table)?.read_by_condition(tx.id, &whole)?;
        }
    }
    // Kept again with the fellows it was told, so it can ask them
    // while its anchor cannot be reached (RULES.md D4250).
    st.tx.branches.fellows(&branch.name, branch.fellows, true);
    st.prepare_again((&tx, staged), (&branch.name, branch.time))?;
    st.tx.branches.kept_again(&branch.name);
    st.tx.branches.unserve(&branch.name);
    if let Some(log) = &st.log {
        for old in branch.superseded.iter().chain([&branch.tx]) {
            log.append(&Record { tx: *old, change: Change::Abort { at: 0 } }.encode())?;
        }
    }
    Ok(())
}
