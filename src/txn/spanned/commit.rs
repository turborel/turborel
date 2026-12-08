//! \[EXTENSION\] (RULES.md D3773, D3777) How a transaction with branches on
//! other ranges commits, by two-phase commit under presumed abort [Mohan,
//! Lindsay and Obermarck, "Transaction Management in the R* Distributed
//! Database Management System", ACM TODS 11(4), 1986]. Every branch
//! prepares, then the transaction's own branch on its anchor range, and
//! the greatest of their prepare times is its global timestamp (RULES.md
//! D3779). The anchor's branch commits first, and its commit record is the
//! decision, which the anchor keeps for the other branches. Each is then
//! told to commit. One not told, its link lost, asks the anchor, which
//! answers from the decision kept (`txn/branches/decided.rs`). Once every
//! branch has learned it, the anchor lets it go. A refusal before the
//! anchor's branch committed rolls back every branch, and a branch that
//! asks then is answered rolled back, as no decision is kept.

use std::sync::Arc;

use super::super::Txn;
use crate::db::{Publish, Staged, State};
use crate::error::{Code, Result, SqlError};
use crate::span::Point;
use crate::span::branches::{Answered, Spanned};
use crate::span::wire::Message;

/// Commits `tx` and every branch of `spanned`, all or none, `tx`'s
/// definitions, `staged`, published by `publish` as it commits.
pub(super) fn committed(
    st: &State,
    tx: &Arc<Txn>,
    spanned: &mut Spanned,
    (staged, publish): (Option<Staged>, &mut Publish<'_>),
) -> Result<()> {
    // Held until every branch was told, so none asking is told it rolled
    // back while it may commit.
    let _committing = st.tx.branches.coordinating(&spanned.name);
    if let Err(e) = spanned.flush(st.jobs.ranging()) {
        aborted(spanned);
        staged.iter().for_each(Staged::discard);
        st.rollback(tx)?;
        return Err(e);
    }
    let mut global = 0;
    // Each branch is told its fellows, so it can ask them while the anchor
    // cannot be reached (RULES.md D4250).
    let ranges: Vec<u64> = spanned.branches.keys().copied().collect();
    for (at, branch) in spanned.branches.values().enumerate() {
        spanned.ranger.reached(Point::Preparing(at));
        match branch.ask(&Message::Prepare(spanned.ranger.now(), ranges.clone()), &spanned.types) {
            Ok(Answered { last: Message::Prepared(time), .. }) => {
                spanned.ranger.saw(time);
                global = global.max(time);
            }
            answered => {
                aborted(spanned);
                staged.iter().for_each(Staged::discard);
                st.rollback(tx)?;
                return Err(answered.err().unwrap_or_else(|| {
                    SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3788: a branch answered PREPARE with no prepare time")
                }));
            }
        }
    }
    let time = spanned.ranger.now();
    if let Err(e) = st.prepare((tx, staged), (&spanned.name, time), &ranges) {
        aborted(spanned);
        // A prepare record whose sync failed keeps the anchor's branch, as
        // the record may stand. No commit record follows it, so the
        // transaction rolled back, as presumed abort reads it, and so does
        // that branch (RULES.md D4232). Its locks go only once its abort
        // record is durable, so on a database that takes no more changes it
        // stays held in doubt until an opening reads the log (RULES.md
        // D4304). An abort record lost leaves no decision, which is read as
        // a rollback all the same.
        if st.tx.branches.listed().iter().any(|b| b.name == spanned.name) {
            drop(st.rollback_prepared(&spanned.name));
        }
        return Err(e);
    }
    spanned.ranger.reached(Point::Prepared);
    let global = global.max(time);
    decided(spanned, st.commit_prepared((&spanned.name, global, true), publish))?;
    spanned.ranger.reached(Point::Decided);
    told(st, spanned, global);
    Ok(())
}

/// Tells every branch of `spanned` to roll back if the anchor's commit,
/// `committed`, failed so that the transaction rolled back, and gives its
/// failure.
fn decided<T>(spanned: &Spanned, committed: Result<(T, Result<()>, bool)>) -> Result<()> {
    match committed {
        Ok((_, Ok(()), _)) => Ok(()),
        // An anchor refused its wait rolled back, and so does every branch,
        // told so (RULES.md D4297).
        Err(e) => {
            if e.code == Code::Conflict {
                aborted(spanned);
            }
            Err(e)
        }
        // A commit refused before its record was written rolled back, and
        // so does every branch, told so (RULES.md D4235). One whose record
        // was appended but not synced, or whose append was answered in
        // doubt (RULES.md D4304), is held in doubt and tells no branch,
        // as each asks and is answered as this range's state stands
        // (RULES.md D25).
        Ok((_, Err(e), recorded)) => {
            if !recorded {
                aborted(spanned);
            }
            Err(e)
        }
    }
}

/// Tells each branch of `spanned` its transaction committed at `global`,
/// and forgets the decision once every range learned it.
fn told(st: &State, spanned: &Spanned, global: u64) {
    let mut all = false;
    for (at, (range, branch)) in spanned.branches.iter().enumerate() {
        spanned.ranger.reached(Point::Committing(at));
        if let Ok(Answered { last: Message::Done(_), .. }) = branch.ask(&Message::Commit(global), &spanned.types) {
            all = st.tx.branches.learned(&spanned.name, *range).is_some_and(|(_, every)| every);
        }
    }
    if all {
        // The transaction committed whatever comes of its end record. One
        // not written leaves the decision kept again after a crash, and a
        // branch asking it then is answered as it was told.
        drop(st.forgotten(&spanned.name));
    }
}

/// Tells every branch of `spanned` to roll back. A branch not told rolls
/// back as its link closes if it is not prepared, and else asks the
/// anchor, which keeps no decision of it.
pub(super) fn aborted(spanned: &Spanned) {
    for branch in spanned.branches.values() {
        drop(branch.ask(&Message::Abort, &spanned.types));
    }
}
