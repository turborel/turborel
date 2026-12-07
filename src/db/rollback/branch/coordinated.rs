//! \[EXTENSION\] A session's transaction sending a message to its branch
//! on another range of its spanning database (RULES.md D3773). The branch
//! is opened at its first message, as the session's authorization
//! identifier and role at the transaction's isolation level, and the
//! transaction's end commits or rolls it back with the rest
//! (`txn/spanned.rs`).

use std::sync::Arc;

use crate::catalog::QualifiedName;
use crate::db::{Database, Session, State};
use crate::error::{Code, Result, SqlError};
use crate::span::Bounds;
use crate::span::branches::{Answered, Batch, Spanned};
use crate::span::wire::{Message, Open};
use crate::txn::Txn;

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
        let open = self.open_template();
        tx.spanned(|spanned| {
            let spanned = spanned.get_or_insert_with(|| Spanned::new(ranger, open, (st.types.clone(), Batch::of(&st.settings))));
            spanned.flush(st.jobs.ranging())?;
            let types = spanned.types.clone();
            let branch = spanned.branch(range)?;
            branch.mark()?;
            branch.wrote |= matches!(message, Message::Write(..));
            branch.ask(message, &types)
        })?
    }

    /// What each branch of its transaction opens with but the name: its
    /// authorization identifier and role, and its transaction's isolation
    /// level.
    pub(super) fn open_template(&self) -> Open {
        Open {
            name: Vec::new(),
            auth: self.auth.borrow().clone(),
            role: self.role.borrow().clone(),
            level: self.mode.get().isolation,
            seen: 0,
        }
    }

    /// \[EXTENSION\] `tx`, just begun, given what opens its branches if
    /// its database spans ranges, so its statements reach the rows of
    /// other ranges (RULES.md D3775).
    pub(crate) fn spanning(&self, st: &State, tx: Arc<Txn>) -> Arc<Txn> {
        if let Some(ranger) = st.jobs.ranging().get() {
            let open = self.open_template();
            // A transaction whose bookkeeping a panic poisoned fails at
            // its next use of it.
            drop(tx.spanned(|spanned| *spanned = Some(Spanned::new(ranger, open, (st.types.clone(), Batch::of(&st.settings))))));
            st.jobs.ranging().keeps(&tx);
        }
        tx
    }
}

impl Session {
    /// \[EXTENSION\] Gives the base tables `tags` names the span tags
    /// their definitions take in place of drawing them, as a branch running
    /// a definition the coordinator drew them for does (RULES.md
    /// D3771). A tag given is taken by the next definition of its table.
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
    /// \[EXTENSION\] Tells this database the bounds of its own range, so
    /// a row whose key they do not hold is written on the range that does
    /// (RULES.md D3612, D3775). Told none, it holds every key it is sent.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn set_span_bounds(&self, bounds: Bounds) -> Result<()> {
        self.snapshot()?.jobs.ranging().set_bounds(bounds);
        Ok(())
    }

    /// \[EXTENSION\] The bounds of its own range, if it was told them.
    pub fn span_bounds(&self) -> Option<Bounds> {
        self.snapshot().ok().and_then(|st| st.jobs.ranging().bounds()).map(|b| (*b).clone())
    }

    /// \[EXTENSION\] The key in the keyspace of its ranges of the row of
    /// the base table `table` whose primary key's columns hold `primary`,
    /// as a range's bounds are given (RULES.md D3771).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or there is no such table,
    /// or it spans no ranges; as the key is made.
    pub fn span_key(&self, table: &QualifiedName, primary: &[crate::value::Value]) -> Result<Vec<u8>> {
        let st = self.snapshot()?;
        let desc = st.catalog.table(table).filter(|t| t.span != 0).ok_or_else(|| {
            SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3771: {}.{} is no table spanning ranges", table.auth, table.ident))
        })?;
        let columns = desc.primary_key().unwrap_or_default();
        let types: Vec<_> = columns.iter().filter_map(|c| desc.columns.get(*c)).map(|c| c.data_type.clone()).collect();
        crate::span::keys::row_key(desc.span, primary, &types)
    }

    /// \[EXTENSION\] The span tag of the base table `table`, 0 if it spans
    /// no ranges, or None if there is no such table (RULES.md D3771).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn span_tag(&self, table: &QualifiedName) -> Result<Option<u64>> {
        Ok(self.snapshot()?.catalog.table(table).map(|t| t.span))
    }

    /// \[EXTENSION\] The span tag of every base table spanning ranges, by
    /// name, its hidden tables among them, as another range given them
    /// makes them alike (`Session::set_span_tags`, RULES.md D3771, D3784).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn span_tags(&self) -> Result<Vec<(QualifiedName, u64)>> {
        Ok(self.snapshot()?.catalog.tables().into_iter().filter(|t| t.span != 0).map(|t| (t.name.clone(), t.span)).collect())
    }
}
