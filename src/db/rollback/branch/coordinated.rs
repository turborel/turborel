//! \[EXTENSION\] A session's transaction sending a message to its branch
//! on another range of its spanning database (RULES.md D3773). The branch
//! is opened at its first message, as the session's authorization
//! identifier and role at the transaction's isolation level, and the
//! transaction's end commits or rolls it back with the rest
//! (`txn/spanned.rs`).

use crate::catalog::QualifiedName;
use crate::db::{Database, Session};
use crate::error::{Code, Result, SqlError};
use crate::span::branches::{Answered, Spanned};
use crate::span::wire::{Message, Open};

impl Session {
    /// \[EXTENSION\] Sends `message` to the branch of the session's
    /// transaction on `range`, beginning the transaction and opening the
    /// branch if they are not yet, and gives its answer (RULES.md D3773).
    /// A WRITE marks the branch as one that wrote.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is given no ranger, or if called back
    /// from a plug-in. SQLCODE -919 if the range's writer cannot be
    /// reached or the link is lost. The error the branch answers with.
    pub fn ask_branch(&self, range: u64, message: &Message) -> Result<Answered> {
        let call = self.enter()?;
        let st = call.state();
        let ranger = st.jobs.ranging().get().ok_or_else(|| {
            SqlError::new(Code::Api, "[EXTENSION] RULES.md D3773: the database is given no ranger, so it spans no ranges")
        })?;
        let tx = self.ensure_transaction(st);
        let open = Open {
            name: Vec::new(),
            auth: self.auth.borrow().clone(),
            role: self.role.borrow().clone(),
            level: self.mode.get().isolation,
            seen: 0,
        };
        tx.spanned(|spanned| {
            let spanned = spanned.get_or_insert_with(|| Spanned::new(ranger, open, st.types.clone()));
            let types = spanned.types.clone();
            let branch = spanned.branch(range)?;
            branch.wrote |= matches!(message, Message::Write(..));
            branch.ask(message, &types)
        })?
    }
}

impl Session {
    /// \[EXTENSION\] Gives the base tables `tags` names the span tags
    /// their definitions take in place of drawing them, as a branch running
    /// a definition the coordinator drew them for does (RULES.md D3771,
    /// D3786). A tag given is taken by the next definition of its table.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if called back from a plug-in.
    pub fn set_span_tags(&self, tags: Vec<(QualifiedName, u64)>) -> Result<()> {
        self.enter()?.state().jobs.ranging().give(tags);
        Ok(())
    }
}

impl Database {
    /// \[EXTENSION\] The span tag of the base table `table`, 0 if it spans
    /// no ranges, or None if there is no such table (RULES.md D3771).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn span_tag(&self, table: &QualifiedName) -> Result<Option<u64>> {
        Ok(self.snapshot()?.catalog.table(table).map(|t| t.span))
    }
}
