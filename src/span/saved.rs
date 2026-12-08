//! \[EXTENSION\] (RULES.md D3775) The savepoints of a transaction with
//! branches. A savepoint is taken on the node as any is, and on each
//! branch where it falls among the branch's changes: before a branch is
//! next sent work, it is told every savepoint of the transaction it does
//! not know yet, in one message with no answer, and takes them then
//! (`Branch::mark`). A branch sent no work since a savepoint holds no
//! change after it, so telling it later takes it in the same place, and a
//! savepoint costs no message of a branch it never reaches. What a
//! statement queued is sent before a savepoint is taken, so every change
//! queued afterwards falls after it. RELEASE drops it from what branches
//! are told. ROLLBACK TO undoes on each branch that knows the savepoint
//! what it did since, every such branch asked before any answer is read,
//! and drops what is queued; a branch that does not know it did nothing
//! since. This is the savepoint of a distributed transaction as R* kept
//! one at each site its work reached [Mohan, Lindsay and Obermarck,
//! "Transaction Management in the R* Distributed Database Management
//! System", ACM TODS 11(4), 1986], each site's savepoint its own and the
//! coordinator's name tying them together.

use std::collections::HashMap;

use super::branches::{Spanned, lost};
use super::link::Ranging;
use super::wire::Message;
use crate::db::State;
use crate::error::Result;
use crate::storage::RowId;
use crate::txn::Txn;

/// A savepoint of a transaction with branches.
pub struct Point {
    /// Its id among the transaction's savepoints, which branches are told.
    pub(crate) id: u64,
    /// Whether the statement running took it, so its failure cancels it.
    pub(crate) in_statement: bool,
    /// The rows that had moved when it was taken (`Spanned::moved`).
    moved: HashMap<RowId, RowId>,
}

impl Spanned {
    /// The ids of the transaction's savepoints, oldest first.
    pub(crate) fn savepoint_ids(&self) -> Vec<u64> {
        self.savepoints.iter().map(|p| p.id).collect()
    }

    /// Has each branch told its savepoints before it is next sent work if
    /// they are not those it knows.
    pub(crate) fn retell(&mut self) {
        let ids = self.savepoint_ids();
        for branch in self.branches.values_mut() {
            branch.told = (branch.known != ids).then(|| ids.clone());
        }
    }

    /// \[EXTENSION\] The savepoint `id` is taken: what the statement queued
    /// is sent, and each branch is told of it before it is next sent work.
    ///
    /// # Errors
    ///
    /// As `flush`.
    pub(crate) fn saved(&mut self, ranging: &Ranging, id: u64) -> Result<()> {
        self.flush(ranging)?;
        self.savepoints.push(Point { id, in_statement: true, moved: self.moved.clone() });
        self.retell();
        Ok(())
    }

    /// \[EXTENSION\] The savepoint `id` and those after it are released.
    pub(crate) fn released(&mut self, id: u64) {
        if let Some(at) = self.savepoints.iter().position(|p| p.id == id) {
            self.savepoints.truncate(at);
            self.retell();
        }
    }

    /// \[EXTENSION\] ROLLBACK TO the savepoint `id`: what is queued is
    /// dropped, and each branch that knows it undoes what it did since.
    /// Every answer is read before an error is given, so each link stays
    /// in step.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    pub(crate) fn rolled_back_to(&mut self, id: u64) -> Result<()> {
        let Some(at) = self.savepoints.iter().position(|p| p.id == id) else { return Ok(()) };
        self.savepoints.truncate(at.saturating_add(1));
        if let Some(point) = self.savepoints.get(at) {
            self.moved.clone_from(&point.moved);
        }
        self.images.clear();
        self.image_bytes = 0;
        let (mut asked, mut failed) = (Vec::new(), None);
        for (range, branch) in &mut self.branches {
            branch.queued.clear();
            branch.wire.clear();
            let Some(known) = branch.known.iter().position(|k| *k == id) else { continue };
            branch.known.truncate(known.saturating_add(1));
            match branch.link.send(Message::RollbackTo(id).encode()) {
                Ok(()) => asked.push(*range),
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        for range in asked {
            let branch = self.branches.get(&range).ok_or_else(|| lost("a branch opened is gone"))?;
            match branch.answer(&self.types) {
                Ok(answered) if matches!(answered.last, Message::Done(_)) => {}
                Ok(answered) => {
                    failed.get_or_insert_with(|| lost(&format!("a branch answered ROLLBACK TO with {:?}", answered.last)));
                }
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        self.retell();
        failed.map_or(Ok(()), Err)
    }
}

/// \[EXTENSION\] Tells `tx`'s branches, if it has any, that its savepoint
/// `id` was taken.
///
/// # Errors
///
/// As `Spanned::saved`. SQLCODE -910 if its lock is poisoned.
pub(crate) fn taken(st: &State, tx: &Txn, id: u64) -> Result<()> {
    tx.spanned(|spanned| spanned.as_mut().map_or(Ok(()), |s| s.saved(st.jobs.ranging(), id)))?
}

/// \[EXTENSION\] Tells `tx`'s branches, if it has any, that its savepoint
/// `id` and those after it were released.
///
/// # Errors
///
/// SQLCODE -910 if its lock is poisoned.
pub(crate) fn released(tx: &Txn, id: u64) -> Result<()> {
    tx.spanned(|spanned| spanned.as_mut().map_or((), |s| s.released(id)))
}

/// \[EXTENSION\] Undoes on `tx`'s branches, if it has any, what they did
/// since its savepoint `id`.
///
/// # Errors
///
/// As `Spanned::rolled_back_to`. SQLCODE -910 if its lock is poisoned.
pub(crate) fn rolled_back(tx: &Txn, id: u64) -> Result<()> {
    tx.spanned(|spanned| spanned.as_mut().map_or(Ok(()), |s| s.rolled_back_to(id)))?
}
