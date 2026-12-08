//! \[EXTENSION\] A branch of a transaction over ranges, served by its
//! range's writer (RULES.md D3788). The node running the transaction opens
//! a link to the writer and sends what its statements do on the range
//! (`span/wire.rs`). The writer runs it in a session of its own, as the
//! transaction's authorization identifier and role and at its isolation
//! level, so every read and write takes the locks and is certified as a
//! local transaction's are. Checks, triggers and the rest run where the
//! statement runs, so a write here changes rows and their index entries
//! alone (`keyed.rs`).
//!
//! A branch ends committed, rolled back or prepared. A link lost before
//! the branch prepared rolls it back. A branch prepared stays, link or
//! none, until its transaction's decision reaches it (RULES.md D3776).
//! Once its link is lost it asks its anchor range for the decision
//! (`outcome.rs`, RULES.md D3777). A link that opens with an outcome
//! asked is a branch on another range asking this one, its anchor. One
//! that opens with PREPARED? is a fellow branch asking while the anchor
//! cannot be reached (`txn/branches/fellows.rs`, RULES.md D4251).

mod defined;
mod fellows;
mod keyed;
mod saved;

pub(super) use keyed::located;

use std::sync::Arc;
use std::time::Duration;

use crate::db::{Database, Session, State};
use crate::error::{Code, Result, SqlError};
use crate::span::gate::{self, Bounded};
use crate::span::wire::{Hand, Message, Open};
use crate::span::{BranchLink, Ranger};
use crate::value::types::TypeRegistry;

/// \[DESIGN\] How long a branch waits for its next message between two
/// looks at whether its database is closing. A link lost is told by the
/// link itself, within its own timeout.
const LOOK: Duration = Duration::from_millis(100);

/// What a branch does after a message.
enum Next {
    /// It goes on.
    On,
    /// It prepared, and waits for its decision.
    Prepared,
    /// It ended.
    Ended,
}

impl Database {
    /// \[EXTENSION\] (RULES.md D3788) What this database knows of the
    /// ranges of its spanning database, if a server gave it that.
    pub fn ranger(&self) -> Option<Arc<dyn Ranger>> {
        self.snapshot().ok().and_then(|st| st.jobs.ranging().get())
    }

    /// \[EXTENSION\] (RULES.md D3788) Makes `ranger` what this database
    /// knows of the ranges of its spanning database and how it reaches
    /// their writers, or none. The branches prepared here with no link
    /// then ask their anchor ranges their decisions through it (RULES.md
    /// D3777). A database given its ranges shows RANGES.TXNS and
    /// INFORMATION_SCHEMA.CLUSTER_TRANSACTIONS (RULES.md D4253, D4254).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn set_ranger(&self, ranger: Option<Arc<dyn Ranger>>) -> Result<()> {
        if ranger.is_some() {
            self.change(|st| {
                crate::system::spanned_tables(&mut st.system);
                Ok(())
            })?;
        }
        self.snapshot()?.jobs.ranging().set(ranger);
        self.request_outcomes();
        Ok(())
    }

    /// \[EXTENSION\] (RULES.md D3788) Serves the branch another node opens
    /// over `link`, until it ends or the link is lost. Its hybrid times
    /// are read from and moved by `ranger`'s clock. A link that opens with
    /// an outcome asked is answered the decision this range, the
    /// transaction's anchor, holds (`Database::branch_outcome`), and the
    /// branch has learned it once it says DONE (`branch_learned`). One that
    /// opens with another message ends with nothing done.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed. A message's own failure is
    /// sent back, and ends nothing.
    pub fn serve_branch(&self, link: &dyn BranchLink, ranger: &dyn Ranger) -> Result<()> {
        let types = self.snapshot()?.types.clone();
        let (open, handing) = match next(link, &types)? {
            Some(Message::Open(open)) => (open, false),
            // [EXTENSION] RULES.md D3789. A hand-off's branch, or what it asks of the range.
            Some(Message::Hand(Hand::Begin(open))) => (open, true),
            Some(Message::Hand(asked)) => return self.serve_hand(asked, link, &types),
            Some(Message::Outcome(name, range)) => {
                let answer = self.branch_outcome(&name).map_or_else(Message::Failed, Message::Decided);
                link.send(answer.encode())?;
                // [EXTENSION] It has learned the decision once it says it
                // committed, never as it asks (RULES.md D4237).
                if let Some(Message::Done(_)) = next(link, &types)? {
                    self.branch_learned(&name, range)?;
                }
                return Ok(());
            }
            Some(Message::AskPrepared(name, _)) => return link.send(self.snapshot()?.tx.branches.asked_prepared(&name).encode()),
            // [EXTENSION] RULES.md D4299. Whether its branch learned the decision its anchor keeps.
            Some(Message::AskLearned(name)) => {
                return link.send(Message::Done(u64::from(self.learned_here(&name)?)).encode());
            }
            // [EXTENSION] A block of a sequence generator's values (RULES.md D3787).
            Some(Message::Next(sequence, count)) => return send_block(link, self.sequence_block(&sequence, count)),
            _ => return Ok(()),
        };
        ranger.saw(open.seen);
        self.snapshot()?.tx.branches.serve(&open.name);
        let session = match begun(self, &open, handing) {
            Ok(session) => session,
            Err(e) => return link.send(Message::Failed(e).encode()),
        };
        let served = link.send(Message::Opened.encode()).and_then(|()| served(&session, (&open, ranger), link, &types));
        match served {
            Ok(Next::Prepared) => self.decided(&open.name, link, &types),
            Ok(Next::Ended) => Ok(()),
            // The link closed or failed before the branch prepared, so it
            // ends rolled back, never as a session dropped may end. One
            // prepared whose PREPARED was lost, or whose prepare failed
            // once its record was written, is kept prepared, so it asks
            // its anchor as a branch whose link is lost does (RULES.md
            // D4298).
            Ok(Next::On) | Err(_) => {
                let rolled = session.rollback();
                let st = self.snapshot()?;
                st.tx.branches.not_prepared(&open.name);
                st.tx.branches.unserve(&open.name);
                drop(st);
                self.request_outcomes();
                served.and(rolled)
            }
        }
    }

    /// \[EXTENSION\] Whether the branch `name` learned the decision its
    /// anchor keeps (`Branches::learned_here`, RULES.md D4299). The
    /// database counts as open while one service writes throughout, not
    /// being opened again, held (following another, deposed, retired or
    /// awaiting its group's state) or stopped by its log, so its branches
    /// were kept again before it looked. A writer of a replicated group
    /// is open so once promoted, which holds it no more.
    fn learned_here(&self, name: &[u8]) -> Result<bool> {
        let service = self.service();
        let open = |st: &State| self.refuse_while_reopening().is_ok() && st.tx.held().is_none() && st.tx.stopped_by().is_none();
        let st = self.snapshot()?;
        let learned = st.tx.branches.learned_here(name, open(&st));
        let after = self.snapshot()?;
        Ok(learned && open(&after) && self.service() == service)
    }

    /// Waits on `link` for the decision of the branch `name`, prepared,
    /// and applies it. A link lost leaves the branch prepared, and it asks
    /// its anchor range for the decision (`outcome.rs`), as it does when a
    /// decision failed here and the answer telling so is lost.
    fn decided(&self, name: &[u8], link: &dyn BranchLink, types: &TypeRegistry) -> Result<()> {
        let lost = || {
            if let Ok(st) = self.snapshot() {
                st.tx.branches.unserve(name);
            }
            self.request_outcomes();
            Ok(())
        };
        loop {
            let Ok(heard) = next(link, types) else { return lost() };
            let ended = match heard {
                None => return lost(),
                Some(Message::Commit(global)) => self.commit_branch(name, global),
                Some(Message::Abort) => self.rollback_branch(name),
                Some(_) => Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3788: a branch prepared takes only its decision")),
            };
            let answer = ended.as_ref().map_or_else(|e| Message::Failed(e.clone()), |()| Message::Done(0));
            let sent = link.send(answer.encode());
            if ended.is_ok() {
                return sent;
            }
            // A branch still prepared whose answer is lost has its link
            // lost, so it asks its anchor as any such branch does (RULES.md
            // D4298).
            if sent.is_err() {
                return lost();
            }
        }
    }
}

/// Answers the messages of the branch `open` began in `session` until
/// it prepares or ends, or its link closes, which is told as going on.
fn served(session: &Session, (open, ranger): (&Open, &dyn Ranger), link: &dyn BranchLink, types: &TypeRegistry) -> Result<Next> {
    let (mut named, mut saved) = (keyed::Named::default(), saved::Saved::default());
    loop {
        let Some(message) = next(link, types)? else { return Ok(Next::On) };
        match answered(session, (open, ranger), (message, &mut named, &mut saved), link) {
            Ok(Next::On) => {}
            Ok(done) => return Ok(done),
            Err(e) => link.send(Message::Failed(e).encode())?,
        }
    }
}

/// Sends what a range answers a node asking a block of a sequence
/// generator's values, `answer` (`Database::sequence_block`), over `link`.
fn send_block(link: &dyn BranchLink, answer: Result<Vec<Message>>) -> Result<()> {
    match answer {
        Ok(messages) => messages.into_iter().try_for_each(|m| link.send(m.encode())),
        Err(e) => link.send(Message::Failed(e).encode()),
    }
}

/// The session the branch `open` runs in, as its authorization identifier
/// and role, its next transaction at its isolation level.
/// Its place in the range's bounds lock is taken first, and the branch is
/// refused while a hand-off holds the lock closed. A hand-off's own branch
/// takes none, as it runs while the lock is closed (RULES.md D3789).
fn begun(db: &Database, open: &Open, handing: bool) -> Result<Session> {
    let st = db.snapshot()?;
    let ranging = st.jobs.ranging();
    let bounded = if handing {
        Bounded::Exempt
    } else if ranging.spans() {
        let entered = ranging.gate().try_enter().ok_or_else(|| gate::refused("the range's keys are being handed off"))?;
        Bounded::Given(entered)
    } else {
        Bounded::Enter
    };
    let session = db.session(&open.auth);
    if let Some(role) = &open.role {
        session.set_role_named(role)?;
    }
    session.branch_level(open.level, bounded)?;
    Ok(session)
}

/// The next message `link` carries, None once it closed.
///
/// # Errors
///
/// SQLCODE -919 if the link is lost or a message is malformed.
pub(super) fn next(link: &dyn BranchLink, types: &TypeRegistry) -> Result<Option<Message>> {
    loop {
        match link.recv(LOOK) {
            Ok(None) => {}
            Ok(Some(bytes)) => return Message::decode(&bytes, types).map(Some),
            Err(e) if e.code == Code::Connection => return Ok(None),
            Err(e) => return Err(e),
        }
    }
}

/// Answers that a message is done, the branch going on.
fn done(link: &dyn BranchLink) -> Result<Next> {
    link.send(Message::Done(0).encode()).map(|()| Next::On)
}

/// Prepares the branch `open` began in `session`, at a hybrid time past
/// `seen`, told its fellow ranges `told`, and answers PREPARED, or FAILED
/// for a prepare that failed but kept the branch.
fn prepared(session: &Session, (open, ranger): (&Open, &dyn Ranger), (seen, told): (u64, Vec<u64>), link: &dyn BranchLink) -> Result<Next> {
    ranger.saw(seen);
    let time = ranger.now();
    session.branch_fellows(&open.name, told)?;
    if let Err(e) = session.prepare_branch(&open.name, time, &[]) {
        // A prepare whose record's sync failed keeps the branch, as the
        // record may stand. It then waits for its decision as a branch
        // prepared does, which the coordinator told FAILED makes a
        // rollback (RULES.md D4232).
        let kept = session.db.prepared_branches().iter().any(|b| b.name == open.name);
        if !kept {
            return Err(e);
        }
        link.send(Message::Failed(e).encode())?;
        return Ok(Next::Prepared);
    }
    link.send(Message::Prepared(time).encode()).map(|()| Next::Prepared)
}

/// Answers `message` of the branch `open` began in `session`.
fn answered(
    session: &Session,
    (open, ranger): (&Open, &dyn Ranger),
    (message, named, saved): (Message, &mut keyed::Named, &mut saved::Saved),
    link: &dyn BranchLink,
) -> Result<Next> {
    match message {
        Message::Scan(scan) => session.branch_scan(open, &scan, link).map(|()| Next::On),
        Message::Get(table, keys) => session.branch_get(open, &table, &keys, link).map(|()| Next::On),
        Message::Fetch(table, ids) => session.branch_fetch(open, (&table, &ids), named, link).map(|()| Next::On),
        Message::Write(table, changes) => {
            let answer = session.branch_write(open, &table, &changes, named)?;
            link.send(answer.encode()).map(|()| Next::On)
        }
        Message::Mark => session.branch_mark(named).map(|()| Next::On),
        Message::Match(asked) => session.branch_match(&asked, link).map(|()| Next::On),
        Message::Next(sequence, count) => send_block(link, session.db.sequence_block(&sequence, count)).map(|()| Next::On),
        Message::Savepoints(ids) => session.branch_savepoints(&ids, saved).map(|()| Next::On),
        Message::RollbackTo(id) => session.branch_rollback_to(id, saved).and_then(|()| done(link)),
        Message::Undo => session.branch_undo(named).and_then(|()| done(link)),
        Message::Prepare(seen, told) => prepared(session, (open, ranger), (seen, told), link),
        ending @ (Message::Commit(_) | Message::Abort) => {
            session.branch_ended(&open.name, matches!(ending, Message::Commit(_)))?;
            link.send(Message::Done(0).encode()).map(|()| Next::Ended)
        }
        Message::Define(define) => {
            let answer = session.branch_define(&define)?;
            link.send(answer.encode()).map(|()| Next::On)
        }
        Message::Open(_)
        | Message::Opened
        | Message::Rows(_)
        | Message::Done(_)
        | Message::Prepared(_)
        | Message::Failed(_)
        | Message::Away(..)
        | Message::Outcome(..)
        | Message::AskPrepared(..)
        | Message::AskLearned(_)
        | Message::Refused
        | Message::Defined(..)
        | Message::Decided(_)
        | Message::Hand(_)
        | Message::Handed(_) => Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3788: a branch was sent an answer")),
    }
}
