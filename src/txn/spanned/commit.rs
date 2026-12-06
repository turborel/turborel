//! \[EXTENSION\] (RULES.md D3773) How a transaction with branches on
//! other ranges commits. Every branch prepares, then the transaction's own
//! branch on its anchor range, and each commits at the greatest of their
//! prepare times, its global timestamp (RULES.md D3777, D3779). A refusal
//! before every branch prepared rolls back every branch.

use std::sync::Arc;

use super::super::Txn;
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::span::branches::{Answered, Spanned};
use crate::span::wire::Message;

/// Commits `tx` and every branch of `spanned`, all or none.
pub(super) fn committed(st: &State, tx: &Arc<Txn>, spanned: &mut Spanned) -> Result<()> {
    if let Err(e) = spanned.flush(st.jobs.ranging()) {
        aborted(spanned);
        st.rollback(tx)?;
        return Err(e);
    }
    let mut global = 0;
    for branch in spanned.branches.values() {
        match branch.ask(&Message::Prepare(spanned.ranger.now()), &spanned.types) {
            Ok(Answered { last: Message::Prepared(time), .. }) => {
                spanned.ranger.saw(time);
                global = global.max(time);
            }
            answered => {
                aborted(spanned);
                st.rollback(tx)?;
                return Err(answered.err().unwrap_or_else(|| {
                    SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3788: a branch answered PREPARE with no prepare time")
                }));
            }
        }
    }
    let time = spanned.ranger.now();
    if let Err(e) = st.prepare(tx, &spanned.name, time) {
        aborted(spanned);
        return Err(e);
    }
    let global = global.max(time);
    for branch in spanned.branches.values() {
        // A branch prepared commits once told, so one not told now is
        // told by its transaction's record (RULES.md D3777).
        drop(branch.ask(&Message::Commit(global), &spanned.types));
    }
    let (_, ended) = st.commit_prepared(&spanned.name, global)?;
    ended
}

/// Tells every branch of `spanned` to roll back. A branch not told rolls
/// back as its link closes, as it is not prepared.
pub(super) fn aborted(spanned: &Spanned) {
    for branch in spanned.branches.values() {
        drop(branch.ask(&Message::Abort, &spanned.types));
    }
}
