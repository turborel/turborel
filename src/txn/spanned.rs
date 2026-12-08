//! \[EXTENSION\] (RULES.md D3773) The end of a transaction of a spanning
//! database with branches on other ranges. A transaction keeps its
//! branches in its bookkeeping (`span/branches.rs`), and its end commits
//! or rolls back every branch with it (`spanned/commit.rs`). One with no
//! branch ends as any transaction does.

mod commit;

use std::sync::Arc;

use super::Txn;
use crate::db::{Publish, Staged, State};
use crate::error::Result;
use crate::span::branches::Spanned;

impl Txn {
    /// \[EXTENSION\] Keeps `entered`, its place in its range's bounds
    /// lock, until it ends (RULES.md D3789).
    pub(crate) fn bound(&self, entered: Option<crate::span::gate::Entered>) {
        if let Some(entered) = entered {
            // A transaction whose bookkeeping a panic poisoned lets its
            // place go at once, and fails at its next use of it.
            if let Ok(mut st) = self.state() {
                st.bounded = Some(entered);
            }
        }
    }

    /// \[EXTENSION\] Runs `f` on its branches on other ranges, none until
    /// a statement opens one.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while holding its bookkeeping.
    pub(crate) fn spanned<R>(&self, f: impl FnOnce(&mut Option<Spanned>) -> R) -> Result<R> {
        Ok(f(&mut self.state()?.spanned))
    }

    /// \[EXTENSION\] Undoes on every branch it marked what its
    /// statement did there, and drops what it queued (RULES.md D3775). A
    /// branch that cannot undo it leaves the transaction able only to roll
    /// back.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while holding its bookkeeping.
    pub(crate) fn undo_spanned(&self) -> Result<()> {
        let mut st = self.state()?;
        let undone = st.spanned.as_mut().map_or(Ok(()), Spanned::undo_statement);
        if undone.is_err() {
            st.doomed = Some("a branch on another range could not undo a statement");
        }
        Ok(())
    }
}

impl State {
    /// \[EXTENSION\] Commits `tx` as `commit` does, and with it every
    /// branch it opened on other ranges, all or none (RULES.md D3773). The
    /// definitions it changed, `staged`, are published by `publish` with
    /// its commit timestamp (RULES.md D3780).
    ///
    /// # Errors
    ///
    /// As `commit`'s. A branch's refusal, every branch and `tx` then
    /// rolled back. SQLCODE -919 if a branch's link was lost before the
    /// transaction was decided, every branch and `tx` then rolled back.
    pub(crate) fn commit_spanning(&self, tx: &Arc<Txn>, staged: Option<Staged>, publish: &mut Publish<'_>) -> Result<()> {
        self.jobs.ranging().ended(tx.id);
        // One that opened no branch, with nothing queued for one, as a
        // change queued opens its branch, commits as any transaction does.
        match (tx.spanned(Option::take)?.filter(|spanned| !spanned.branches.is_empty()), staged) {
            (None, None) => self.commit(tx),
            (None, Some(staged)) => self.commit_publishing(tx, &mut |at| publish(&staged, at)),
            (Some(mut spanned), staged) => commit::committed(self, tx, &mut spanned, (staged, publish)),
        }
    }

    /// \[EXTENSION\] Rolls back `tx` as `rollback` does, and with it every
    /// branch it opened on other ranges (RULES.md D3773).
    ///
    /// # Errors
    ///
    /// As `rollback`'s.
    pub(crate) fn rollback_spanning(&self, tx: &Arc<Txn>) -> Result<()> {
        self.jobs.ranging().ended(tx.id);
        if let Some(spanned) = tx.spanned(Option::take)? {
            commit::aborted(&spanned);
        }
        self.rollback(tx)
    }

    /// \[EXTENSION\] Sends every change of rows of other ranges `tx`
    /// queued (RULES.md D3775). A database told no bounds queues none, and
    /// pays one load.
    ///
    /// # Errors
    ///
    /// As `Spanned::flush`.
    pub(crate) fn flush_spanned(&self, tx: &Txn) -> Result<()> {
        let ranging = self.jobs.ranging();
        if !ranging.spans() {
            return Ok(());
        }
        tx.spanned(|spanned| spanned.as_mut().map_or(Ok(()), |s| s.flush(ranging)))?
    }
}
