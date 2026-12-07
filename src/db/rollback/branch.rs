//! \[EXTENSION\] A session's transaction prepared as a branch of a
//! transaction over ranges, and a branch's end (RULES.md D3776, D3777). A
//! server's range link calls these for the branches its ranges run. No
//! statement does.

mod coordinated;
mod defining;
mod handing;
mod outcome;
mod ranged;
mod served;

use std::sync::Arc;

use crate::catalog::QualifiedName;
use crate::db::{Database, Session, State};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::settings::COMMIT_SYNC;
use crate::span::PreparedBranch;
use crate::txn::Txn;
pub(in crate::db) use defining::spreads;

impl Session {
    /// \[EXTENSION\] Prepares the session's transaction as the branch `name`
    /// of a transaction over ranges, at hybrid time `time` (RULES.md D3776).
    /// `ranges` are none for a branch on another range than its
    /// transaction's anchor. For the anchor's own branch they are the other
    /// ranges, and its commit is the transaction's decision, kept for them
    /// until each learned it (`Database::branch_outcome`, RULES.md D3777).
    /// Its reserved increments are applied and its deferred constraints
    /// checked first, as for a commit. The session then holds no
    /// transaction, and its database keeps the branch, with its locks and
    /// versions and the definitions it changed, until
    /// `Database::commit_branch` publishes them with its commit or
    /// `Database::rollback_branch` ends it (RULES.md D3780). A session with
    /// no transaction prepares one that read and wrote nothing.
    ///
    /// # Errors
    ///
    /// As `commit`'s refusals, the transaction rolled back. SQLCODE -900
    /// for a transaction that wrote a temporary table. SQLCODE -910 for a branch of that name prepared already, or
    /// if called back from a plug-in. The log's, if the prepare record
    /// cannot be written or synced, the branch then kept all the same.
    pub fn prepare_branch(&self, name: &[u8], time: u64, ranges: &[u64]) -> Result<()> {
        let call = self.enter()?;
        self.db.noted(self.prepare_in(call.state(), (name, time), ranges))
    }

    /// `prepare_branch`'s work in the snapshot `st`.
    fn prepare_in(&self, st: &Arc<State>, (name, time): (&[u8], u64), ranges: &[u64]) -> Result<()> {
        let tx = self.ensure_transaction(st);
        let checked = st.fold(&tx).and_then(|()| self.check_at_commit(st, &tx)).and_then(|()| st.commit_admitted(&tx));
        // A branch kept again after a crash makes its rows again before
        // its definitions are published, so one does not change both
        // (RULES.md D3780).
        let defining = self.inner.borrow().staged.is_some();
        let mixed = if defining { self.wrote_rows(st, &tx) } else { None };
        let checked = checked.and_then(|()| mixed.map_or(Ok(()), |table| Err(wrote_into(&table))));
        if let Err(e) = checked {
            // [ISO/IEC 9075:1992 §14.3 GR5a] its changes canceled.
            self.rollback_in(st)?;
            return Err(e);
        }
        // The definitions it changed are kept with the branch, published
        // as it commits (RULES.md D3780).
        let staged = self.take_staged();
        let ending = self.end_transaction();
        let Some(ended) = ending else { return Ok(()) };
        ended.set_sync_commit(st.settings.is_on(COMMIT_SYNC));
        let prepared = st.prepare((&ended, staged), (name, time), ranges);
        self.locators_ended(false);
        self.temporaries_ended(st, Some(ended.id));
        prepared
    }
}

/// Invalid transaction state: schema and data statement mixing not
/// supported [ISO/IEC 9075-2:2023 §9.17 GR11].
const SCHEMA_AND_DATA_MIXING: SqlState = SqlState::of_bytes(*b"25007");

impl Session {
    /// A table as `st` publishes it whose rows `tx` wrote, not one its
    /// staged definitions made, gave new storage or gave columns, whose
    /// rows they carry (RULES.md D3780). None if it wrote none.
    pub(in crate::db) fn wrote_rows(&self, st: &Arc<State>, tx: &Txn) -> Option<QualifiedName> {
        let defining = self.inner.borrow().staged.is_some();
        let seen = if defining { self.definitions(Arc::clone(st)).ok() } else { None };
        tx.written_tables().into_iter().find(|t| {
            match (st.catalog.table(t), seen.as_ref().map_or(st.catalog.table(t), |s| s.catalog.table(t))) {
                (Some(published), Some(staged)) => {
                    published.generation == staged.generation && published.columns.len() == staged.columns.len()
                }
                (Some(_), None) => true,
                (None, _) => false,
            }
        })
    }
}

/// \[EXTENSION\] SQLSTATE 25007, of a transaction over ranges that
/// changed both definitions and rows (RULES.md D3780), its branch here
/// having written rows of `table`.
pub(in crate::db) fn wrote_into(table: &QualifiedName) -> SqlError {
    let msg = format!(
        "[EXTENSION] RULES.md D3780: a transaction over ranges changes definitions or rows, not both, and it wrote rows of {table}"
    );
    SqlError::new(Code::Unsupported, msg).with_state(SCHEMA_AND_DATA_MIXING)
}

/// \[EXTENSION\] SQLSTATE 25007, as `wrote_into`, of no one table.
pub(in crate::db) fn mixing() -> SqlError {
    SqlError::new(Code::Unsupported, "[EXTENSION] RULES.md D3780: a transaction over ranges changes definitions or rows, not both")
        .with_state(SCHEMA_AND_DATA_MIXING)
}

impl Database {
    /// \[EXTENSION\] Commits the branch `name` prepared here, its
    /// transaction committed at global timestamp `global` (RULES.md D3777).
    /// It waits for each branch before it in the global order
    /// (`txn/branches.rs`). Then it commits at a commit timestamp taken
    /// now, its commit record naming `global`, publishes the definitions
    /// it changed (RULES.md D3780), and returns once it is durable.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no branch of that name is prepared here, or it was
    /// told to commit already. SQLCODE -922 if its commit record's sync
    /// failed, so it is held in doubt (RULES.md D25).
    pub fn commit_branch(&self, name: &[u8], global: u64) -> Result<()> {
        let mut taken = Vec::new();
        let (tx, ended) = self.snapshot()?.commit_prepared((name, global), &mut |staged, at| {
            taken = self.published(staged, at)?;
            Ok(())
        })?;
        taken.into_iter().for_each(crate::db::ddl::Dropped::discard);
        if ended.as_ref().err().is_some_and(|e| e.code == Code::InDoubt) {
            self.hold_in_doubt(tx);
        } else {
            self.count_ended(ended.is_ok());
        }
        self.maintain_if_due();
        self.noted(ended)
    }

    /// \[EXTENSION\] Rolls back the branch `name` prepared here (RULES.md
    /// D3777).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if no branch of that name is prepared here, or it was
    /// told to commit. SQLCODE -914 if a change could not be undone, the
    /// branch ended all the same (RULES.md D19).
    pub fn rollback_branch(&self, name: &[u8]) -> Result<()> {
        let ended = self.snapshot()?.rollback_prepared(name);
        if !ended.as_ref().err().is_some_and(|e| e.code == Code::Api) {
            self.count_ended(false);
        }
        self.maintain_if_due();
        self.noted(ended)
    }

    /// \[EXTENSION\] The branches prepared here and not yet ended, in the
    /// order of their names (RULES.md D3777).
    pub fn prepared_branches(&self) -> Vec<PreparedBranch> {
        self.snapshot().map(|st| st.tx.branches.listed()).unwrap_or_default()
    }

    /// \[EXTENSION\] The greatest global timestamp a branch committed here
    /// named, 0 for none (RULES.md D3777). A range's hybrid clock reads
    /// past it before a branch prepares here.
    pub fn greatest_global(&self) -> u64 {
        self.snapshot().map_or(0, |st| st.tx.branches.greatest())
    }
}
