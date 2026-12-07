//! \[EXTENSION\] (RULES.md D3777) The decisions of transactions over ranges
//! asked of their anchor ranges, by the presumed abort protocol
//! (`txn/branches/decided.rs`). The anchor answers each branch that asks,
//! and once every branch has learned a decision it writes the end record
//! that lets it go. A branch prepared here with no link to tell it its
//! decision, its link lost or the branch kept again after a crash, asks
//! its anchor range through the job `turborel-branch-outcomes` until it
//! learns it, the job's rounds apart by a wait drawn under a doubling
//! ceiling (`Branches::next_wait`). The anchor is the range its name
//! begins with (`span/branches.rs`).

use std::time::Duration;

use crate::db::{Database, State};
use crate::error::{Code, Result, SqlError};
use crate::log::record::{Change, Record};
use crate::span::Ranger;
use crate::span::branches::LOOK;
use crate::span::wire::{Decision, Message};
use crate::txn::NO_TRANSACTION;
use crate::value::types::TypeRegistry;

impl State {
    /// Writes the end record of the transaction over ranges `name`, whose
    /// every branch learned its decision. It is not synced: one lost to a
    /// crash leaves the decision kept, and a branch asking again is
    /// answered as before.
    ///
    /// # Errors
    ///
    /// The log's, if it cannot append it.
    pub(crate) fn forgotten(&self, name: &[u8]) -> Result<()> {
        let Some(log) = &self.log else { return Ok(()) };
        self.tx.taking_changes()?;
        log.append(&Record { tx: NO_TRANSACTION, change: Change::Forgotten { name: name.to_vec() } }.encode()).map(drop)
    }
}

impl Database {
    /// \[EXTENSION\] The decision of the transaction over ranges `name`,
    /// anchored here, that its branch on `range` asks (RULES.md D3777):
    /// committed at its global timestamp while the decision is kept, not
    /// yet decided while it is committing here or its branch is prepared
    /// here, and else rolled back, as a transaction this range keeps no
    /// decision of never commits. The branch on `range` has then learned a
    /// decision kept, and the last to learn it lets it go.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. The log's, if the end
    /// record cannot be appended, the decision let go all the same.
    pub fn branch_outcome(&self, name: &[u8], range: u64) -> Result<Decision> {
        let st = self.snapshot()?;
        let (decision, all) = st.tx.branches.outcome(name, range);
        if all {
            st.forgotten(name)?;
        }
        Ok(decision)
    }

    /// Asks for the job that asks the decisions of the branches kept here
    /// with no link to tell them.
    pub(in crate::db) fn request_outcomes(&self) {
        let unserved = self.snapshot().is_ok_and(|st| !st.tx.branches.unserved().is_empty());
        if unserved {
            self.request_branch_outcomes();
        }
    }

    /// The outcomes job's work. It asks the anchor range of each branch
    /// kept here with no link for its transaction's decision, and commits
    /// or rolls back each that learns one. While any has not, it asks to
    /// run again after a wait drawn as `Branches::next_wait` says, between
    /// the ranger's tick and CLUSTER.LOG_WAIT_MS. It does nothing while the
    /// database is given no ranger, whose setting asks for it again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. A branch's own failure is
    /// left for the next round.
    pub(in crate::db) fn ask_outcomes(&self) -> Result<Option<Duration>> {
        let st = self.snapshot()?;
        let Some(ranger) = st.jobs.ranging().get() else { return Ok(None) };
        let types = st.types.clone();
        drop(st);
        let mut undecided = false;
        let seed = u64::try_from(self.snapshot()?.clock.now()).unwrap_or(0) ^ ranger.own().rotate_left(32);
        for name in self.snapshot()?.tx.branches.unserved() {
            // An anchor that cannot be reached is asked of its fellows
            // instead (RULES.md D4251).
            let answer = asked(&*ranger, &name, &types).or_else(|_| self.asked_fellows(&*ranger, &name, &types));
            let ended = match answer {
                Ok(Message::Decided(Decision::Committed(global))) => self.commit_branch(&name, global),
                Ok(Message::Decided(Decision::Aborted)) => self.rollback_branch(&name),
                _ => Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3777: no decision learned")),
            };
            undecided |= ended.is_err() && self.snapshot()?.tx.branches.unserved().contains(&name);
        }
        let now = self.snapshot()?;
        let branches = &now.tx.branches;
        if !undecided {
            branches.calm();
            return Ok(None);
        }
        Ok(Some(branches.next_wait(ranger.outcome_waits(), seed)))
    }
}

/// The answer the anchor range of the transaction `name` gives `ranger`'s
/// range asking its decision, over a link of its own.
///
/// # Errors
///
/// SQLCODE -919 if the anchor cannot be reached, the link is lost or the
/// answer is malformed.
fn asked(ranger: &dyn Ranger, name: &[u8], types: &TypeRegistry) -> Result<Message> {
    asked_of(ranger, anchor_of(name)?, &Message::Outcome(name.to_vec(), ranger.own()), types)
}

/// The answer the writer of `range` gives `ranger`'s range sending it
/// `message`, over a link of its own.
///
/// # Errors
///
/// SQLCODE -919 if it cannot be reached, the link is lost or the answer
/// is malformed.
pub(super) fn asked_of(ranger: &dyn Ranger, range: u64, message: &Message, types: &TypeRegistry) -> Result<Message> {
    let link = ranger.open(range)?;
    link.send(message.encode())?;
    loop {
        if let Some(bytes) = link.recv(LOOK)? {
            return Message::decode(&bytes, types);
        }
    }
}

/// The anchor range of the transaction `name`, the eight bytes it begins
/// with, big-endian.
///
/// # Errors
///
/// SQLCODE -919 for a name too short to hold one.
fn anchor_of(name: &[u8]) -> Result<u64> {
    let first = name.get(..8).and_then(|b| <[u8; 8]>::try_from(b).ok());
    first
        .map(u64::from_be_bytes)
        .ok_or_else(|| SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3777: a branch's name names no anchor range"))
}
