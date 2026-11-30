//! \[EXTENSION\] The end of a transaction with its request's statement.
//! It is committed after the statement's completion and rolled back after
//! its failure. A completion told before the end waits for what it rests
//! on (RULES.md D850).

use turborel::error::SqlState;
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
        match outcome {
            Ok(()) => last,
            // [DESIGN] A statement run outside a transaction completed, and
            // the database's service ended after, as a hand-over ends it
            // (RULES.md D1413, D1491). Its completion is told, and the
            // session's next request is refused as a connection lost.
            Err(e) if !open && matches!(last, Reply::Complete(_)) && e.sqlstate() == SqlState::CONNECTION_FAILURE => last,
            Err(e) => Reply::Error(Failure::from(&e)),
        }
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
