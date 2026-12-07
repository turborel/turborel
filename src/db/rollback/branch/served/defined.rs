//! \[EXTENSION\] A definition run by a branch, as the node running its
//! transaction ran it on its own range (RULES.md D3786). The branch runs
//! the statement's text with the default schema it ran with, its base
//! tables taking the span tags they took there, so every range holds the
//! same catalog. It answers with the ranges next to its own.

use std::sync::Arc;

use super::super::mixing;
use crate::db::Session;
use crate::error::Result;
use crate::span::wire::{Define, Message};
use crate::txn::Txn;

impl Session {
    /// Runs `define` in the branch, and gives its answer, DEFINED with the
    /// ranges next below and above this one, 0 for none.
    ///
    /// # Errors
    ///
    /// SQLSTATE 25007 if the branch wrote rows (RULES.md D3780). The
    /// definition's own, which the asking node's statement then fails of.
    pub(super) fn branch_define(&self, define: &Define) -> Result<Message> {
        let ranging = {
            let call = self.enter()?;
            let st = call.state();
            let inner = self.inner.borrow();
            let wrote = |tx: &Arc<Txn>| inner.staged.as_ref().map_or(tx.changes_held() > 0, |s| s.mixed(tx));
            if inner.tx.as_ref().is_some_and(wrote) {
                return Err(mixing());
            }
            st.jobs.ranging().give(define.tags.clone());
            st.jobs.ranging().bounds()
        };
        // One that runs outside a transaction ends the branch's, which did
        // nothing else; the branch's end then finds none.
        if define.alone {
            if self.inner.borrow().staged.is_some() {
                return Err(super::super::mixing());
            }
            self.rollback()?;
        }
        let schema = self.schema.replace(define.schema.clone());
        let ran = self.direct(&define.sql);
        self.schema.replace(schema);
        ran?;
        Ok(ranging.map_or(Message::Defined(0, 0), |own| Message::Defined(own.below, own.above)))
    }
}
