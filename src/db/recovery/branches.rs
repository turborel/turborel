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
//! again (`Database::keep_branches_again`). An abort record ends its old
//! transaction, so no later recovery keeps that one. A transaction of its
//! own makes its changes again, a row it inserted inserted again under a
//! new id, and counts as having read the whole of each table the branch
//! joined, since what the branch read is not logged. That is more than it
//! read, so it refuses more than it must and never less. It then prepares
//! under the branch's name and hybrid time, as the branch did, and is kept
//! with its locks and versions as a branch prepared is. It prepares at
//! `KEPT_AGAIN`, so no other branch kept again is refused for it, as the
//! branches were ordered against each other as they first prepared.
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
use crate::db::{Database, Staged};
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
        let mut left: Vec<Left> = open
            .into_iter()
            .filter_map(|(tx, _, change)| {
                // An anchor's branch left undecided is rolled back, as its
                // coordinator is gone, and as an outcome asked of it is
                // presumed (`txn/branches/decided.rs`, RULES.md D3777).
                if let Change::Prepared { name, time, joined, ranges, fellows } = change
                    && ranges.is_empty()
                {
                    let defined = defined.remove(&tx).unwrap_or_default();
                    Some(Left { tx, name, time, joined, fellows, changes: Vec::new(), defined })
                } else {
                    None
                }
            })
            .collect();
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
    /// The log's, if the old transaction's abort record cannot be
    /// appended. A write's or the prepare's.
    pub(in crate::db) fn keep_branches_again(&self) -> Result<()> {
        let st = self.snapshot()?;
        for branch in st.tx.branches.take_left() {
            // Synced with the prepare record after it.
            if let Some(log) = &st.log {
                log.append(&Record { tx: branch.tx, change: Change::Abort { at: 0 } }.encode())?;
            }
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
            let staged = if branch.defined.is_empty() { None } else { Some(Staged::logged(&st, branch.defined)?) };
            let seen = staged.as_ref().map_or(&st, Staged::state);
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
            st.tx.branches.unserve(&branch.name);
        }
        self.request_outcomes();
        Ok(())
    }
}
