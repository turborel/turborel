//! \[EXTENSION\] A system-generated self-referencing column's generator
//! restarted (RULES.md D4179). Its subtable family shares one generator
//! [ISO/IEC 9075-2:2023 §4.17.9], so it is restarted in the maximal
//! supertable, and every subtable is given the generator restarted.

use super::super::{State, rule};
use crate::ast::AlterColumnAction;
use crate::catalog::{Generated, TableDesc};
use crate::error::Result;

impl State {
    /// The subtables of `desc`'s family, each given the generator of
    /// `desc`'s system-generated self-referencing column `column`, just
    /// restarted by `action`. There are none if `column` is no such
    /// column, or `action` alters no generator.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if `desc` is a subtable, whose family's generator is
    /// restarted in its maximal supertable.
    pub(in crate::db) fn family_restarted(&self, desc: &TableDesc, column: &str, action: &AlterColumnAction) -> Result<Vec<TableDesc>> {
        if !restarts(action) {
            return Ok(Vec::new());
        }
        let generated = desc.column(column).and_then(|at| desc.columns.get(at)).and_then(|c| c.generated.as_ref());
        let Some(Generated::SystemReference(sequence)) = generated else {
            return Ok(Vec::new());
        };
        let maximal = self.maximal_table(&desc.name, &[]);
        if maximal != desc.name {
            let msg = format!(
                "[EXTENSION] the self-referencing column {column} of {} draws from the generator of its family, which is restarted in {maximal}",
                desc.name
            );
            return Err(rule(msg));
        }
        let mut family = Vec::new();
        for table in self.catalog.tables() {
            if table.name == desc.name || self.maximal_table(&table.name, &[]) != desc.name {
                continue;
            }
            let mut sub = table.clone();
            for c in &mut sub.columns {
                if let Some(Generated::SystemReference(s)) = &mut c.generated {
                    s.clone_from(sequence);
                }
            }
            family.push(sub);
        }
        Ok(family)
    }
}

/// Whether `action` alters a generator.
fn restarts(action: &AlterColumnAction) -> bool {
    match action {
        AlterColumnAction::Identity { .. } => true,
        AlterColumnAction::SetDefault(_)
        | AlterColumnAction::DropDefault
        | AlterColumnAction::DropIdentity
        | AlterColumnAction::DropExpression
        | AlterColumnAction::AddScope(_)
        | AlterColumnAction::DropScope(_)
        | AlterColumnAction::Rename(_)
        | AlterColumnAction::SetNotNull
        | AlterColumnAction::DropNotNull
        | AlterColumnAction::SetDataType(_) => false,
    }
}
