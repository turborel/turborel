//! \[EXTENSION\] A definition run by a branch, as the node running its
//! transaction ran it on its own range (RULES.md D3786). The branch runs
//! the statement's text with the default schema it ran with, its base
//! tables taking the span tags they took there, so every range holds the
//! same catalog. It answers with the ranges next to its own.

use super::super::mixing;
use crate::db::Session;
use crate::error::Result;
use crate::span::wire::{Define, Message};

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
            let tx = self.inner.borrow().tx.clone();
            if tx.is_some_and(|tx| self.wrote_rows(st, &tx)) {
                return Err(mixing());
            }
            st.jobs.ranging().give(define.tags.clone());
            st.jobs.ranging().bounds()
        };
        let schema = self.schema.replace(define.schema.clone());
        let ran = self.direct(&define.sql);
        self.schema.replace(schema);
        ran?;
        Ok(ranging.map_or(Message::Defined(0, 0), |own| Message::Defined(own.below, own.above)))
    }
}
