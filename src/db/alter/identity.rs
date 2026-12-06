//! [ISO/IEC 9075-2:2023 §11.20 to §11.22] ALTER COLUMN of an identity
//! column or a generated column. That is SET GENERATED and the options of
//! its sequence generator, DROP IDENTITY and DROP EXPRESSION. Each changes the
//! column's descriptor alone, and no row.
//!
//! \[EXTENSION\] RESTART alone restarts too the generator a column draws
//! its values from that is no identity column, a system-generated
//! self-referencing column's or a node's or edge's identity's, so a
//! database's script gives back where each stood (RULES.md D4179).

use crate::ast::{AlterColumnAction, SequenceOptions};
use crate::catalog::{ColumnDesc, Generated, GraphColumn, QualifiedName, SequenceDesc};
use crate::db::State;
use crate::db::rule;
use crate::db::sequences::Epochs;
use crate::error::Result;

impl State {
    /// Column `c` of table `qn` altered as `action` says, an action of
    /// §11.20 to §11.22, written at `at`. A restart takes its epoch from `epochs`.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if the column is not an identity column [§11.12 SR7],
    /// or not a generated column [§11.12 SR8], or the options break §9.37's
    /// Syntax Rules.
    pub(in crate::db) fn alter_generation(
        &self,
        (qn, c): (&QualifiedName, &mut ColumnDesc),
        (action, at): (&AlterColumnAction, usize),
        epochs: &mut Epochs,
    ) -> Result<()> {
        let no_identity = |name: &str| rule(format!("[ISO/IEC 9075-2:2023 §11.12 SR7] column {name} of {qn} is not an identity column"));
        match action {
            AlterColumnAction::Identity { always, options } => {
                if always.is_none()
                    && restart_alone(options)
                    && let Some(sequence) = drawn_generator(c)
                {
                    *sequence = self.altered(sequence.clone(), options, (at, epochs))?;
                    return Ok(());
                }
                let Some(Generated::Identity(identity)) = &mut c.generated else { return Err(no_identity(&c.name)) };
                // [§11.20 SR1, GR1] the options, as §9.37 alters a generator.
                identity.sequence = self.altered(identity.sequence.clone(), options, (at, epochs))?;
                // [§11.20 GR2] ALWAYS, or BY DEFAULT.
                if let Some(always) = always {
                    identity.always = *always;
                }
            }
            // [§11.21 GR2] no identity column; [GR3] its generator destroyed,
            // its counter dropped as the database next opens (RULES.md D62).
            AlterColumnAction::DropIdentity => {
                if c.identity().is_none() {
                    return Err(no_identity(&c.name));
                }
                c.generated = None;
            }
            // [§11.22 GR2] a base column, "NEVER" generated, its values kept.
            AlterColumnAction::DropExpression => {
                if c.generation().is_none() {
                    return Err(rule(format!("[ISO/IEC 9075-2:2023 §11.12 SR8] column {} of {qn} is not a generated column", c.name)));
                }
                c.generated = None;
            }
            AlterColumnAction::SetDefault(_)
            | AlterColumnAction::DropDefault
            | AlterColumnAction::AddScope(_)
            | AlterColumnAction::DropScope(_)
            | AlterColumnAction::Rename(_)
            | AlterColumnAction::SetNotNull
            | AlterColumnAction::DropNotNull
            | AlterColumnAction::SetDataType(_) => {
                return Err(crate::db::api(
                    "[DESIGN] a default is altered by db/defaults.rs, a scope by db/alter/scope.rs, a name by db/alter/rename.rs, a NOT NULL or a type in db/alter",
                ));
            }
        }
        Ok(())
    }
}

/// Whether `o` is RESTART alone.
pub(in crate::db) fn restart_alone(o: &SequenceOptions) -> bool {
    let set = o.increment.is_none() && o.maximum.is_none() && o.minimum.is_none() && o.cycle.is_none();
    set && o.start.is_none() && o.restart.is_some()
}

/// \[EXTENSION\] The generator column `c` draws its values from that is
/// no identity column's, if it has one. That is a system-generated
/// self-referencing column's [ISO/IEC 9075-2:2023 §4.17.9], or a node's or
/// edge's identity's (RULES.md D4179).
fn drawn_generator(c: &mut ColumnDesc) -> Option<&mut SequenceDesc> {
    match &mut c.generated {
        Some(Generated::SystemReference(sequence) | Generated::Graph(GraphColumn::Node(sequence) | GraphColumn::Edge(sequence))) => {
            Some(sequence)
        }
        Some(
            Generated::Identity(_)
            | Generated::Expression(_)
            | Generated::DerivedReference(_)
            | Generated::SystemTime { .. }
            | Generated::Graph(GraphColumn::From | GraphColumn::To),
        )
        | None => None,
    }
}
