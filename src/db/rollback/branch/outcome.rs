//! \[EXTENSION\] (RULES.md D3777) The decisions of transactions over ranges
//! asked of their anchor ranges, by the presumed abort protocol
//! (`txn/branches/decided.rs`). The anchor answers each branch that asks,
//! and once every branch has learned a decision it writes the end record
//! that lets it go. A branch prepared here with no link to tell it its
//! decision, its link lost or the branch kept again after a crash, asks
//! its anchor range through the job `turborel-branch-outcomes` until it
//! learns it, telling the anchor over the same link once it committed
//! (RULES.md D4237), the job's rounds apart by a wait drawn under a doubling
//! ceiling (`Branches::next_wait`). The anchor is the range its name
//! begins with (`span/branches.rs`).
//!
//! The same job asks, for each decision kept here that a branch has not
//! said it learned, its range LEARNED?, as the coordinator of two-phase
//! commit sends its decision again until each participant acknowledges it
//! (Bernstein, Hadzilacos and Goodman, "Concurrency Control and Recovery
//! in Database Systems", Addison-Wesley, 1987, chapter 7). A branch whose
//! DONE was lost said so once and never again, so without asking the
//! decision would be kept for good (RULES.md D4299).

use std::time::Duration;

use crate::db::{Database, State};
use crate::error::{Code, Result, SqlError};
use crate::log::record::{Change, Record};
use crate::span::branches::LOOK;
use crate::span::wire::{Decision, Message};
use crate::span::{BranchLink, Ranger};
use crate::txn::NO_TRANSACTION;
use crate::value::types::TypeRegistry;

// Unit tests of the job's asking (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;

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
    /// anchored here, that a branch asks (RULES.md D3777): committed at
    /// its global timestamp while the decision is kept, not yet decided
    /// while it is committing here or its branch is prepared here, and
    /// else rolled back, as a transaction this range keeps no decision of
    /// never commits. Asking learns nothing (RULES.md D4237). It answers
    /// not yet decided unless the database stood open throughout
    /// (`while_open`), as one being opened again has yet to keep its
    /// decisions again, and a decision it does not see is no rollback
    /// (RULES.md D4300).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn branch_outcome(&self, name: &[u8]) -> Result<Decision> {
        Ok(self.while_open(|st| st.tx.branches.outcome(name))?.unwrap_or(Decision::Undecided))
    }

    /// \[EXTENSION\] What `read` gives of the branches and decisions kept
    /// here, if one service stood open and writing from before it read to
    /// after: not being opened again, held (following another, deposed,
    /// retired or awaiting its group's state) or stopped by its log, so its
    /// branches and decisions were kept again before it read (RULES.md
    /// D4300). A writer of a replicated group is open so once promoted,
    /// which holds it no more. None otherwise.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub(in crate::db) fn while_open<T>(&self, read: impl FnOnce(&State) -> T) -> Result<Option<T>> {
        let service = self.service();
        let open = |st: &State| self.refuse_while_reopening().is_ok() && st.tx.held().is_none() && st.tx.stopped_by().is_none();
        let before = self.snapshot()?;
        if !open(&before) {
            return Ok(None);
        }
        let read = read(&before);
        let after = self.snapshot()?;
        Ok((open(&after) && self.service() == service).then_some(read))
    }

    /// \[EXTENSION\] Notes that the branch of the transaction `name` on
    /// `range` committed as its decision says, so it has learned it. The
    /// last to learn it lets it go (RULES.md D3777, D4237).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. The log's, if the end
    /// record cannot be appended, the decision let go all the same.
    pub fn branch_learned(&self, name: &[u8], range: u64) -> Result<()> {
        let st = self.snapshot()?;
        if st.tx.branches.learned(name, range).is_some_and(|(_, all)| all) {
            st.forgotten(name)?;
        }
        Ok(())
    }

    /// Asks for the job that asks the decisions of the branches kept here
    /// with no link to tell them.
    pub(in crate::db) fn request_outcomes(&self) {
        let unserved = self.snapshot().is_ok_and(|st| !st.tx.branches.unserved().is_empty() || !st.tx.branches.unlearned().is_empty());
        if unserved {
            self.request_branch_outcomes();
        }
    }

    /// The outcomes job's work. It asks the anchor range of each branch
    /// kept here with no link for its transaction's decision, and commits
    /// or rolls back each that learns one, and asks LEARNED? for each
    /// decision kept here not yet learned (`ask_learned`). While any branch
    /// or decision is still waited on, it asks to run again after a wait
    /// drawn as `Branches::next_wait` says, between the ranger's tick and
    /// CLUSTER.LOG_WAIT_MS. It does nothing while the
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
        let mut deferred = Vec::new();
        // The earliest prepared first, as a branch told committed waits
        // for none before it (RULES.md D4303).
        for name in self.snapshot()?.tx.branches.unserved_oldest() {
            // An anchor that cannot be reached is asked of its fellows
            // instead (RULES.md D4251).
            let answer = asked(&*ranger, &name, &types)
                .map(|(link, answer)| (Some(link), answer))
                .or_else(|_| self.asked_fellows(&*ranger, &name, &types).map(|answer| (None, answer)));
            let ended = match answer {
                // [EXTENSION] It tells the anchor once it committed, so a
                // commit that fails asks again (RULES.md D4237). It waits
                // for no branch before it, as this job may be what ends
                // that one, so it is tried again below (RULES.md D4303).
                Ok((link, Message::Decided(Decision::Committed(global)))) => match self.commit_branch_when(&name, global, false) {
                    Ok(()) => {
                        if let Some(link) = link {
                            drop(link.send(Message::Done(0).encode()));
                        }
                        Ok(())
                    }
                    Err(e) if e.code == Code::TransactionState => {
                        deferred.push((global, name));
                        continue;
                    }
                    Err(e) => Err(e),
                },
                Ok((_, Message::Decided(Decision::Aborted))) => self.rollback_branch(&name),
                _ => Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3777: no decision learned")),
            };
            undecided |= ended.is_err() && self.snapshot()?.tx.branches.unserved().contains(&name);
        }
        // Each left told its global timestamp, in the global order, pass
        // after pass while one commits, as each ended lets the next go on.
        // One still left is asked in the next round, its anchor learning
        // it committed by LEARNED? (RULES.md D4299, D4303).
        deferred.sort();
        loop {
            let before = deferred.len();
            deferred.retain(|(global, name)| self.commit_branch_when(name, *global, false).is_err());
            if deferred.is_empty() || deferred.len() == before {
                break;
            }
        }
        undecided |= !deferred.is_empty();
        undecided |= self.ask_learned(&*ranger, &types)?;
        let now = self.snapshot()?;
        let branches = &now.tx.branches;
        if !undecided {
            branches.calm();
            return Ok(None);
        }
        Ok(Some(branches.next_wait(ranger.outcome_waits(), seed)))
    }

    /// \[EXTENSION\] Asks LEARNED? of each range yet to learn a decision
    /// kept here, noting each that did (RULES.md D4299). Whether any is
    /// still awaited, for the next round.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. A range not reached is
    /// asked again next round.
    fn ask_learned(&self, ranger: &dyn Ranger, types: &TypeRegistry) -> Result<bool> {
        for (name, ranges) in self.snapshot()?.tx.branches.unlearned() {
            for range in ranges {
                if let Ok((_, Message::Done(1))) = asked_of(ranger, range, &Message::AskLearned(name.clone()), types) {
                    self.branch_learned(&name, range)?;
                }
            }
        }
        Ok(!self.snapshot()?.tx.branches.unlearned().is_empty())
    }
}

/// The answer the anchor range of the transaction `name` gives `ranger`'s
/// range asking its decision, over a link of its own, and the link.
///
/// # Errors
///
/// SQLCODE -919 if the anchor cannot be reached, the link is lost or the
/// answer is malformed.
fn asked(ranger: &dyn Ranger, name: &[u8], types: &TypeRegistry) -> Result<(Box<dyn BranchLink>, Message)> {
    asked_of(ranger, anchor_of(name)?, &Message::Outcome(name.to_vec(), ranger.own()), types)
}

/// The answer the writer of `range` gives `ranger`'s range sending it
/// `message`, over a link of its own, and the link.
///
/// # Errors
///
/// SQLCODE -919 if it cannot be reached, the link is lost or the answer
/// is malformed.
pub(super) fn asked_of(ranger: &dyn Ranger, range: u64, message: &Message, types: &TypeRegistry) -> Result<(Box<dyn BranchLink>, Message)> {
    let link = ranger.open(range)?;
    link.send(message.encode())?;
    loop {
        if let Some(bytes) = link.recv(LOOK)? {
            return Message::decode(&bytes, types).map(|answer| (link, answer));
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
