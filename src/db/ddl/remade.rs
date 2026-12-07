//! \[EXTENSION\] The definitions of a branch kept again after a crash,
//! made anew from its log records with what each makes kept, so the rows
//! the branch makes again in their storage are published with them
//! (RULES.md D3780).

use std::sync::Arc;

use super::super::alter::Made;
use super::super::sequences::Epochs;
use super::super::{State, api};
use super::Staged;
use crate::ast::SqlStatement;
use crate::binder::making_typed;
use crate::error::Result;
use crate::log::record::Change;
use crate::parser::Parser;

impl Staged {
    /// \[EXTENSION\] The definitions `changes` make on `published`, as
    /// logged, a branch's that a log read left prepared, kept again
    /// (`db/recovery/branches.rs`). What each makes is kept, so the rows
    /// the branch makes again in its state are published with them.
    ///
    /// # Errors
    ///
    /// A change's own, as in `State::apply_change`.
    pub(in crate::db) fn logged(published: &Arc<State>, changes: Vec<Change>) -> Result<Staged> {
        let mut next = State::clone(published);
        let made = changes.iter().map(|change| next.remake(change)).collect::<Result<Vec<_>>>()?;
        Ok(Staged { state: Arc::new(next), base: published.generation, changes, made, carried: 0 })
    }

    /// What its transaction's statements see.
    pub(in crate::db) fn state(&self) -> &Arc<State> {
        &self.state
    }
}

impl State {
    /// Makes `change` anew, as `apply_change` does with nothing made, and
    /// gives what it made of a table's storage and indexes.
    fn remake(&mut self, change: &Change) -> Result<Option<Made>> {
        self.give_tags(change);
        if let Change::AlterTable { table, action, schema, zone, epochs, typed, .. } = change {
            let _typed = making_typed(*typed);
            let action = Parser::for_stored(action)?.alter_table_action()?;
            let altered = self.alter_table((table, schema, *zone), &action, (None, None, &mut Epochs::logged(epochs, false)))?;
            return Ok(Some(altered.1));
        }
        if let Change::Defined { auth, role, schema, now, sql, placed, epochs, typed, numbered, .. } = change {
            let _typed = making_typed(*typed);
            let SqlStatement::Schema { statement, .. } = Parser::for_stored(sql)?.sql_statement()? else {
                return Err(api(format!("[DESIGN] {sql} is not a schema statement")));
            };
            let defined = (placed.as_ref(), None, &mut Epochs::logged(epochs, *numbered));
            return Ok(self.define(((auth, role.as_deref()), schema, *now), &statement, defined)?.made);
        }
        self.apply_change(change, None).map(|_| None)
    }
}
