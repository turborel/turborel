//! \[EXTENSION\] (RULES.md D4251) A branch prepared here asks its fellow
//! branches for its transaction's decision while its anchor cannot be
//! reached, by the cooperative termination protocol of Bernstein,
//! Hadzilacos and Goodman, "Concurrency Control and Recovery in Database
//! Systems" (Addison-Wesley, 1987), chapter 7. Each fellow's range is
//! asked PREPARED? over a link of its own. A fellow that learned the
//! transaction committed tells it, and one that rolled back, or that was
//! not prepared and is now refused, tells it rolled back, as the anchor's
//! own branch prepares only once every other has, so it never commits.
//! Fellows all prepared, or not reached, tell nothing, and the branch
//! waits for its anchor, as two-phase commit must. An anchor that answers
//! not yet decided is alive and decides, so its fellows are not asked.

use super::outcome::asked_of;
use crate::db::Database;
use crate::error::{Code, Result, SqlError};
use crate::span::Ranger;
use crate::span::wire::{Decision, Message};
use crate::value::types::TypeRegistry;

impl Database {
    /// The decision of the transaction over ranges `name` that the fellows
    /// of its branch here tell `ranger`'s range, as the module's
    /// documentation says.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if no fellow tells one.
    pub(super) fn asked_fellows(&self, ranger: &dyn Ranger, name: &[u8], types: &TypeRegistry) -> Result<Message> {
        let own = ranger.own();
        let fellows = self.snapshot()?.tx.branches.fellows_of(name);
        let ask = Message::AskPrepared(name.to_vec(), own);
        for fellow in fellows.into_iter().filter(|&range| range != own) {
            match asked_of(ranger, fellow, &ask, types).map(|(_, answer)| answer) {
                Ok(Message::Decided(Decision::Committed(global))) => return Ok(Message::Decided(Decision::Committed(global))),
                Ok(Message::Decided(Decision::Aborted) | Message::Refused) => return Ok(Message::Decided(Decision::Aborted)),
                _ => {}
            }
        }
        Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D4251: no fellow branch told the decision"))
    }
}
