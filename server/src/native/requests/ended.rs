//! \[EXTENSION\] The end of a transaction with its request's statement.
//! It is committed after the statement's completion and rolled back after
//! its failure. A completion told before the end waits for what it rests
//! on (RULES.md D850).

use turborel::error::{SqlError, SqlState};
use turborel_protocol::{Failure, Reply};

use super::Held;

impl Held {
    /// \[EXTENSION\] `last`, the reply of a statement whose request ends the
    /// transaction with it, once it is ended. It is committed after a
    /// completion, and the commit's failure takes its place if it fails. It
    /// is rolled back after a failure, and the rollback's failure takes its
    /// place if that fails, the tables then damaged (RULES.md D19). A
    /// query's cursor left open, its rows not all sent, keeps the
    /// transaction.
    pub(super) fn ended(&mut self, last: Reply) -> Reply {
        let open = self.session.transaction().is_some();
        let outcome = match &last {
            Reply::Complete(_) => self.session.commit(),
            Reply::Error(_) => self.session.rollback(),
            Reply::Suspended
            | Reply::Lob(_)
            | Reply::Prepared { .. }
            | Reply::Description(_)
            | Reply::Rows(_)
            | Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Notice(_)
            | Reply::Status { .. }
            | Reply::Pong
            | Reply::Debug(_)
            | Reply::Event(_) => {
                return last;
            }
        };
        let Err(e) = outcome else { return last };
        // A commit record the statement wrote, its own or its
        // transaction's, is noted before its sync, and taken only once the
        // statement is told (`finished`).
        let wrote = self.session.canceller().served().last_committed().is_some();
        if ended_after((open, wrote), &last, &e) {
            return last;
        }
        Reply::Error(Failure::from(&e))
    }

    /// \[DESIGN\] `last`, told before its transaction ends though its
    /// statement ran to be told at the end (RULES.md D850). It is given once
    /// what it rests on is durable, and the failure of that wait takes its
    /// place.
    pub(super) fn settled(&self, last: Reply) -> Reply {
        match self.session.settle_told() {
            Ok(()) => last,
            Err(e) => Reply::Error(Failure::from(&e)),
        }
    }
}

/// \[DESIGN\] Whether `last` is told though the commit after it failed
/// with `failed` (RULES.md D1413, D1491). It is of a statement that changed
/// nothing, as it held no transaction, `open`, and wrote no commit record,
/// `wrote`. It completed, and the database's service ended after it, as a
/// hand-over ends it. Its completion is told, and the session's next
/// request is refused as a connection lost. A statement that changed
/// anything is told the failure, so no completion is told of a change
/// not known durable in the group, and its client connects again.
fn ended_after((open, wrote): (bool, bool), last: &Reply, failed: &SqlError) -> bool {
    !open && !wrote && matches!(last, Reply::Complete(_)) && failed.sqlstate() == SqlState::CONNECTION_FAILURE
}

#[cfg(test)]
mod tests {
    use turborel::error::{Code, SqlError, SqlState};
    use turborel_protocol::{Completed, Failure, Reply};

    use super::ended_after;

    /// Verifies: [DESIGN] RULES.md D1491. A completion is told in place of
    /// the commit's failure only of a statement that changed nothing, whose
    /// service ended after it. MC/DC of its four conditions, each shown
    /// alone to decide against the first case. A transaction open, a
    /// commit record written, the reply a failure, and the commit failing
    /// otherwise than as a connection lost, each tell the failure.
    #[test]
    fn a_completion_is_told_as_its_service_ends_after_it() {
        let lost = SqlError::new(Code::Connection, "ended").with_state(SqlState::CONNECTION_FAILURE);
        let other = SqlError::new(Code::Api, "refused");
        let complete = Reply::Complete(Completed::default());
        let failure = Reply::Error(Failure::from(&other));
        let none = (false, false);
        assert!(ended_after(none, &complete, &lost));
        assert!(!ended_after((true, false), &complete, &lost), "a transaction open");
        assert!(!ended_after((false, true), &complete, &lost), "a commit record written");
        assert!(!ended_after(none, &failure, &lost), "a failure");
        assert!(!ended_after(none, &complete, &other), "another failure");
    }
}
