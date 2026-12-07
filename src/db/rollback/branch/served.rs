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
//! asked is a branch on another range asking this one, its anchor.

mod defined;
mod keyed;
mod saved;

use std::sync::Arc;
use std::time::Duration;

use crate::db::{Database, Session};
use crate::error::{Code, Result, SqlError};
use crate::span::wire::{Message, Open};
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
    /// D3777).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn set_ranger(&self, ranger: Option<Arc<dyn Ranger>>) -> Result<()> {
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
        let open = match next(link, &types)? {
            Some(Message::Open(open)) => open,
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
            _ => return Ok(()),
        };
        ranger.saw(open.seen);
        let session = match begun(self, &open) {
            Ok(session) => session,
            Err(e) => return link.send(Message::Failed(e).encode()),
        };
        let served = link.send(Message::Opened.encode()).and_then(|()| served(&session, (&open, ranger), link, &types));
        match served {
            Ok(Next::Prepared) => self.decided(&open.name, link, &types),
            Ok(Next::Ended) => Ok(()),
            // The link closed or failed before the branch prepared, so it
            // ends rolled back, never as a session dropped may end.
            Ok(Next::On) | Err(_) => {
                let rolled = session.rollback();
                served.and(rolled)
            }
        }
    }

    /// Waits on `link` for the decision of the branch `name`, prepared,
    /// and applies it. A link lost leaves the branch prepared, and it asks
    /// its anchor range for the decision (`outcome.rs`).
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
            link.send(answer.encode())?;
            if ended.is_ok() {
                return Ok(());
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

/// The session the branch `open` runs in, as its authorization identifier
/// and role, its next transaction at its isolation level.
fn begun(db: &Database, open: &Open) -> Result<Session> {
    let session = db.session(&open.auth);
    if let Some(role) = &open.role {
        session.set_role_named(role)?;
    }
    session.branch_level(open.level)?;
    Ok(session)
}

/// The next message `link` carries, None once it closed.
///
/// # Errors
///
/// SQLCODE -919 if the link is lost or a message is malformed.
fn next(link: &dyn BranchLink, types: &TypeRegistry) -> Result<Option<Message>> {
    loop {
        match link.recv(LOOK) {
            Ok(None) => {}
            Ok(Some(bytes)) => return Message::decode(&bytes, types).map(Some),
            Err(e) if e.code == Code::Connection => return Ok(None),
            Err(e) => return Err(e),
        }
    }
}

/// Prepares the branch `open` began in `session`, at a hybrid time past
/// `seen`, and answers PREPARED, or FAILED for a prepare that failed but
/// kept the branch.
fn prepared(session: &Session, (open, ranger): (&Open, &dyn Ranger), seen: u64, link: &dyn BranchLink) -> Result<Next> {
    ranger.saw(seen);
    let time = ranger.now();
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
        Message::Savepoints(ids) => session.branch_savepoints(&ids, saved).map(|()| Next::On),
        Message::RollbackTo(id) => {
            session.branch_rollback_to(id, saved)?;
            link.send(Message::Done(0).encode()).map(|()| Next::On)
        }
        Message::Undo => {
            session.branch_undo(named)?;
            link.send(Message::Done(0).encode()).map(|()| Next::On)
        }
        Message::Prepare(seen) => prepared(session, (open, ranger), seen, link),
        Message::Commit(_) => {
            session.commit()?;
            link.send(Message::Done(0).encode()).map(|()| Next::Ended)
        }
        Message::Abort => {
            session.rollback()?;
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
        | Message::Defined(..)
        | Message::Decided(_) => Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3788: a branch was sent an answer")),
    }
}
