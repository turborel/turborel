//! \[EXTENSION\] (RULES.md D3773) The end of a transaction of a spanning
//! database with branches on other ranges. A transaction keeps its
//! branches in its bookkeeping (`span/branches.rs`), and its end commits
//! or rolls back every branch with it (`spanned/commit.rs`). One with no
//! branch ends as any transaction does.

mod commit;

use std::sync::Arc;

use super::Txn;
use crate::db::State;
use crate::error::Result;
use crate::span::branches::Spanned;

impl Txn {
    /// \[EXTENSION\] Runs `f` on its branches on other ranges, none until
    /// a statement opens one.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while holding its bookkeeping.
    pub(crate) fn spanned<R>(&self, f: impl FnOnce(&mut Option<Spanned>) -> R) -> Result<R> {
        Ok(f(&mut self.state()?.spanned))
    }
}

impl State {
    /// \[EXTENSION\] Commits `tx` as `commit` does, and with it every
    /// branch it opened on other ranges, all or none (RULES.md D3773).
    ///
    /// # Errors
    ///
    /// As `commit`'s. A branch's refusal, every branch and `tx` then
    /// rolled back. SQLCODE -919 if a branch's link was lost before the
    /// transaction was decided, every branch and `tx` then rolled back.
    pub(crate) fn commit_spanning(&self, tx: &Arc<Txn>) -> Result<()> {
        match tx.spanned(Option::take)? {
            None => self.commit(tx),
            Some(spanned) => commit::committed(self, tx, &spanned),
        }
    }

    /// \[EXTENSION\] Rolls back `tx` as `rollback` does, and with it every
    /// branch it opened on other ranges (RULES.md D3773).
    ///
    /// # Errors
    ///
    /// As `rollback`'s.
    pub(crate) fn rollback_spanning(&self, tx: &Arc<Txn>) -> Result<()> {
        if let Some(spanned) = tx.spanned(Option::take)? {
            commit::aborted(&spanned);
        }
        self.rollback(tx)
    }
}
