//! \[EXTENSION\] The referential actions of the rows a statement deleted
//! and updated, at its end [ISO/IEC 9075:1992 §11.8 GR5, GR6], each adding
//! what it does to what the statement did.
//!
//! With MATCH PARTIAL a row matches every referenced row its values not
//! null equal. So an action is done only to the rows it matches no other
//! row for, which are its unique matching rows [GR3b]. Which rows match
//! which is taken as it was before the statement [GR4]. That is the
//! referenced table now, with the rows the statement wrote as they were.
//! The association of a row with a referenced row is dropped as that row
//! is acted for, if it was deleted or updated in a column the row is not
//! null in. So the last of the rows a row matched to go acts on it.
//!
//! What they keep is bounded as the statement's effects are (RULES.md
//! D38). Three things are lists that spill. They are the rows matching
//! each row acted for, gathered before any is acted on, and, for MATCH
//! PARTIAL, the referenced table as it was before the statement and the
//! referenced rows each row matched then. That table is made once for each
//! table, its rows found by their values through lookups made once of it
//! (`integrity/before.rs`). The values the statement gave [GR7], and the
//! associations dropped [GR4], are maps that spill (`spill/map.rs`).

use super::before::Before;
use super::references::same_value;
use super::{Effect, Effects};
use crate::bytes::{Put, Reader};
use crate::catalog::{ForeignKey, MatchType, QualifiedName, ReferentialAction, TableDesc};
use crate::db::defaults::default_row;
use crate::db::generated::Generating;
use crate::db::{State, StatementContext, api};
use crate::error::{Code, Result, SqlError, SqlState, Subject};
use crate::exec::{HeldRows, NoSubqueries};
use crate::spill::ListSpace;
use crate::spill::map::SpillMap;
use crate::storage::{Row, RowId, project};
use crate::txn::Txn;
use crate::value::Value;
use crate::value::codec::{put_value, value};
use crate::value::types::TypeRegistry;
use std::ops::ControlFlow;
use std::sync::Arc;

/// What the referential actions of a statement keep while they run, in
/// the statement's space. The values given [GR7] are kept under each one's
/// table, row and column. For MATCH PARTIAL, the associations dropped
/// [GR4] are kept, each a row of a foreign key with a referenced row,
/// under the foreign key's name and the two rows. So is each referenced
/// table as it was before the statement, made when first needed.
struct Acting {
    space: ListSpace,
    given: SpillMap,
    dropped: SpillMap,
    before: Vec<Before>,
    /// Of each table a RESTRICT judges, the ids of the rows the statement
    /// changed and their first states (`State::before_changed`).
    changed: Vec<(SpillMap, Before)>,
}

/// Row `row` of a referenced table, `parent`, deleted, or (with its values
/// now) updated, from `old`.
struct Change<'a> {
    parent: &'a QualifiedName,
    row: RowId,
    old: &'a Row,
    new: Option<Row>,
}

/// The action `rule` of a foreign key, `fk`, named `name`, of `child`, for
/// the row `change` deleted or updated. The row's referenced values were
/// `key`, and are now `new_key` if it was updated. `defaults` are those of
/// SET DEFAULT.
struct Action<'a> {
    child: &'a TableDesc,
    name: &'a QualifiedName,
    fk: &'a ForeignKey,
    change: &'a Change<'a>,
    rule: ReferentialAction,
    key: Vec<Value>,
    new_key: Option<Vec<Value>>,
    defaults: Row,
    /// [ISO/IEC 9075-2:2023 §15.14 GR7a, GR9] What each row it changes is
    /// given. That is each generated column's value, and its identity
    /// column's next value if SET DEFAULT sets it.
    generating: Generating,
}

impl State {
    /// [§11.8 GR5, GR6] Runs the referential actions of the rows `effects`
    /// deleted and updated, each adding what it does to `effects`, until
    /// none is left to run. If no foreign key has an action, none runs and
    /// what the statement did is not read again. The values the statement
    /// gave are kept [GR7] only of the tables an action may give values to.
    pub(super) fn referential_actions(self: &Arc<Self>, tx: &Txn, effects: &mut Effects<'_>) -> Result<()> {
        // None looked for where no table has a foreign key or is a node
        // table (RULES.md D415).
        let constrained = self.catalog.constrained();
        if !constrained.foreign_keys && !constrained.nodes {
            return Ok(());
        }
        let acted: Vec<&QualifiedName> = self.catalog.tables().into_iter().filter(|t| self.acts_on(&t.name)).map(|t| &t.name).collect();
        // [EXTENSION] [GS §4.2, R12.1] A node deleted acts on its edges.
        let nodes = self.catalog.tables().into_iter().any(|t| self.has_edges(&t.name));
        if acted.is_empty() && !nodes {
            return Ok(());
        }
        let mut acting = Acting::new(&effects.space);
        effects.done.visit(&mut |effect| {
            let Effect::Updated { table, id, columns, .. } = effect else { return Ok(()) };
            if !acted.contains(&table) {
                return Ok(());
            }
            let now = self.storage_of(table)?.get(tx.id, *id)?.unwrap_or_default();
            for &c in columns {
                acting.given.insert(&given_key(table, *id, c), &value_record(now.get(c).unwrap_or(&Value::Null)))?;
            }
            Ok(())
        })?;
        let mut at = 0_usize;
        while let Some(effect) = effects.done.get(at)? {
            at = at.saturating_add(1);
            let (parent, old, row, updated) = match &effect {
                Effect::Deleted { table, old, id } => {
                    if self.has_edges(table) {
                        self.node_deleted(tx, (table, old), effects)?;
                    }
                    (table, old, *id, false)
                }
                Effect::Updated { table, old, id, .. } => (table, old, *id, true),
                Effect::Inserted { .. } => continue,
            };
            let new = if updated { Some(self.storage_of(parent)?.get(tx.id, row)?.unwrap_or_default()) } else { None };
            let change = Change { parent, row, old, new };
            // [ISO/IEC 9075-2:2023 §4.17.9] A row of a subtable of the
            // referenced table is a superrow's of it. A child's foreign keys
            // are its own and its supertables'.
            for child in self.catalog.tables() {
                for (name, fk) in self.foreign_keys_of(&child.name).into_iter().filter(|(_, fk)| self.reaches(parent, &fk.table)) {
                    self.act(tx, (child, name, fk), &change, (effects, &mut acting))?;
                }
            }
        }
        Ok(())
    }

    /// The action of `fk`, foreign key `name` of `child`, on the rows that
    /// match the row `change` deleted or updated. With MATCH PARTIAL these
    /// are its unique matching rows [GR3b, GR5b, GR6b]. The rows that match
    /// are all found before any is acted on.
    fn act(
        self: &Arc<Self>,
        tx: &Txn,
        (child, name, fk): (&TableDesc, &QualifiedName, &ForeignKey),
        change: &Change<'_>,
        (effects, acting): (&mut Effects<'_>, &mut Acting),
    ) -> Result<()> {
        let updated = change.new.is_some();
        let action = if updated { fk.on_update } else { fk.on_delete };
        let key = project(change.old, &fk.referenced).ok_or_else(|| api(format!("[DESIGN] a row of {} is short", fk.table)))?;
        let new_key = change.new.as_ref().and_then(|new| project(new, &fk.referenced));
        // [GR6] An update acts only where a referenced value not null changed.
        // A value equal by the column's collation changes nothing.
        let normal = self.normal(&fk.table, &fk.referenced, &key)?;
        let new_normal = new_key.as_ref().map(|k| self.normal(&fk.table, &fk.referenced, k)).transpose()?;
        let changed = new_normal.as_ref().is_some_and(|k| normal.iter().zip(k).any(|(was, now)| !was.is_null() && !same_value(was, now)));
        if (updated && !changed) || action == ReferentialAction::NoAction {
            return Ok(());
        }
        if action == ReferentialAction::Restrict && fk.match_type != MatchType::Partial {
            return self.restricted(tx, (child, name, fk), &key, (effects, acting));
        }
        // [GR5a iii, GR6a iii] SET DEFAULT gives the child's defaults [§11.5 GR2].
        let defaults = if action == ReferentialAction::SetDefault {
            default_row(child, effects.user.of(self.catalog.roles()), effects.now)?
        } else {
            Vec::new()
        };
        // No row the statement deleted is found, because the transaction reads its own changes.
        let matching = self.matching_rows(tx, (child, fk), &key, effects.space.clone())?;
        let draws = action == ReferentialAction::SetDefault
            && fk.columns.iter().any(|&c| child.columns.get(c).is_some_and(|c| c.identity().is_some()));
        let generating = Generating::of(self, child, draws)?;
        let done = Action { child, name, fk, change, rule: action, key, new_key, defaults, generating };
        for found in matching {
            self.act_on(tx, &done, found?, (effects, acting))?;
        }
        Ok(())
    }

    /// `done`'s action on row `row_id` of its foreign key's table, `row`,
    /// which matches the row changed. With MATCH PARTIAL it acts only if
    /// that is a unique matching row [GR3b].
    fn act_on(
        self: &Arc<Self>,
        tx: &Txn,
        done: &Action<'_>,
        (row_id, row): (RowId, Row),
        (effects, acting): (&mut Effects<'_>, &mut Acting),
    ) -> Result<()> {
        let (child, fk, change) = (&done.child.name, done.fk, done.change);
        let updated = change.new.is_some();
        let values = project(&row, &fk.columns).ok_or_else(|| api(format!("[DESIGN] a row of {child} is short")))?;
        let mut associated =
            if fk.match_type == MatchType::Partial { Some(acting.associated(self, tx, (done, &values), effects)?) } else { None };
        let unique = match &mut associated {
            Some(rows) => acting.unique((done.name, row_id), rows, change.row, dropped_by(&values, &done.key, done.new_key.as_deref()))?,
            None => true,
        };
        if !unique {
            return Ok(());
        }
        // [ISO/IEC 9075-2:2023 §15.18 GR9b iv, GR10b iv] A unique matching row is refused.
        if done.rule == ReferentialAction::Restrict {
            return Err(restrict_violation(done.name, child, change.parent));
        }
        // [GR8] A row a cursor changed is a cursor operation conflict.
        effects.cursors.acted_on(child, row_id);
        let cx = StatementContext { st: self, tx };
        if done.rule == ReferentialAction::Cascade && !updated {
            // [ISO/IEC 9075-2:2023 §15.8 GR2] Its BEFORE triggers run first.
            effects.before_deleted_row(cx, child, (row_id, &row))?;
            // [GR5a i, GR5b i] The matching rows are deleted.
            self.delete_row(tx, child, row_id)?;
            return effects.deleted(child, row_id, row);
        }
        if let Some(rows) = &mut associated
            && done.rule == ReferentialAction::Cascade
        {
            self.check_cascade(tx, (done.name, child, fk, change.parent), (rows, effects), (&done.key, done.new_key.as_deref()))?;
        }
        let (mut next, mut columns) = acted((fk, done.rule, &done.defaults), &row, (change.old, done.new_key.as_deref(), updated));
        done.generating.give(self, &mut next, &NoSubqueries)?;
        let given: Vec<usize> = done.generating.columns().filter(|c| !columns.contains(c)).collect();
        columns.extend(given);
        // [ISO/IEC 9075-2:2023 §15.14 GR5] Its BEFORE triggers run first.
        let next = effects.before_updated_row(cx, (child, &columns), (row_id, &row, next))?;
        acting.give((done.name, child, row_id), &next, &columns)?;
        self.update_row(tx, child, row_id, &next)?;
        effects.updated(child, row_id, (row, &next), &columns)
    }

    /// [§11.8 GR6b i] A CASCADE of MATCH PARTIAL gives a row the new value
    /// V of a referenced column only if every row of `parent` updated in
    /// the statement that the row matched before it, its `associated`, now
    /// has a value not distinct from V there. Else it is a triggered data
    /// change violation.
    fn check_cascade(
        &self,
        tx: &Txn,
        (name, child, fk, parent): (&QualifiedName, &QualifiedName, &ForeignKey, &QualifiedName),
        (associated, effects): (&mut HeldRows<RowId>, &mut Effects<'_>),
        (key, new): (&[Value], Option<&[Value]>),
    ) -> Result<()> {
        let mut of = SpillMap::new(effects.space.clone());
        associated.visit(&mut |id| of.insert(&id.to_le_bytes(), &[]))?;
        effects.done.visit(&mut |e| {
            let Effect::Updated { table, id, .. } = e else { return Ok(()) };
            let theirs = table == parent && of.contains(&id.to_le_bytes())?;
            if !theirs {
                return Ok(());
            }
            let now = self.storage_of(parent)?.get(tx.id, *id)?.and_then(|r| project(&r, &fk.referenced));
            let agrees = now.as_ref().is_some_and(|now| {
                key.iter()
                    .zip(new.unwrap_or_default())
                    .zip(now)
                    .all(|((was, v), there)| was.is_null() || same_value(was, v) || same_value(there, v))
            });
            if agrees {
                return Ok(());
            }
            Err(SqlError::new(
                Code::Constraint,
                format!("[ISO/IEC 9075:1992 §11.8 GR6b i] rows of {parent} a row matched are updated to distinct values"),
            )
            .with_state(SqlState::TRIGGERED_DATA_CHANGE_VIOLATION)
            .about(Subject::constraint(name.parts(), child.parts())))
        })
    }
}

impl State {
    /// [ISO/IEC 9075-2:2023 §15.18 GR7, GR9a iv, GR10a iv] RESTRICT of
    /// `fk`, foreign key `name` of `child`, with MATCH SIMPLE or FULL, of a
    /// referenced row whose referenced values were `key`, deleted or given
    /// a distinct one. It is refused if a row of `child` matched it before
    /// the statement. A row the statement did not change is read as it is
    /// now, through the child's index. One it changed is read as it was
    /// first.
    fn restricted(
        &self,
        tx: &Txn,
        (child, name, fk): (&TableDesc, &QualifiedName, &ForeignKey),
        key: &[Value],
        (effects, acting): (&mut Effects<'_>, &mut Acting),
    ) -> Result<()> {
        if key.iter().any(Value::is_null) {
            return Ok(());
        }
        let parent = &fk.table;
        if !acting.changed.iter().any(|(_, b)| b.table == child.name) {
            let made = self.before_changed(&child.name, &mut effects.done, &effects.space)?;
            acting.changed.push(made);
        }
        let Some((changed, before)) = acting.changed.iter_mut().find(|(_, b)| b.table == child.name) else { return Ok(()) };
        let mut found = false;
        self.each_row_with(tx, &child.name, (&fk.columns, key), &mut |id, _| {
            found = !changed.contains(&id.to_le_bytes())?;
            Ok(if found { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
        })?;
        let mut was = before.matched(&fk.columns, key)?;
        was.visit(&mut |_| {
            found = true;
            Ok(())
        })?;
        if found { Err(restrict_violation(name, &child.name, parent)) } else { Ok(()) }
    }
}

/// [ISO/IEC 9075-2:2023 §15.18 GR9a iv, GR10a iv] A row of `child` matched
/// a row of `parent` deleted or re-keyed, so RESTRICT of foreign key
/// `name` raises a restrict violation.
fn restrict_violation(name: &QualifiedName, child: &QualifiedName, parent: &QualifiedName) -> SqlError {
    SqlError::new(
        Code::Constraint,
        format!("[ISO/IEC 9075-2:2023 §15.18 GR9a iv, GR10a iv] a row of {child} matches a row of {parent} deleted or updated: FOREIGN KEY {name} is RESTRICT"),
    )
    .with_state(SqlState::RESTRICT_VIOLATION)
    .about(Subject::constraint(name.parts(), child.parts()))
}

impl Acting {
    /// Nothing kept yet. What it will keep is held in `space`.
    fn new(space: &ListSpace) -> Acting {
        let (given, dropped) = (SpillMap::new(space.clone()), SpillMap::new(space.clone()));
        Acting { space: space.clone(), given, dropped, before: Vec::new(), changed: Vec::new() }
    }

    /// [§11.8 GR3b, GR4] The rows of the table `done` acts for a change to
    /// that a row whose referencing values are `values` matched before the
    /// statement that did `effects`. They are found in that table as it was
    /// then, made the first time, through its lookups
    /// (`integrity/before.rs`).
    fn associated(
        &mut self,
        db: &State,
        tx: &Txn,
        (done, values): (&Action<'_>, &[Value]),
        effects: &mut Effects<'_>,
    ) -> Result<HeldRows<RowId>> {
        let parent = done.change.parent;
        if !self.before.iter().any(|b| b.table == *parent) {
            let made = db.before_statement(tx, parent, &mut effects.done, &effects.space)?;
            self.before.push(made);
        }
        let Some(before) = self.before.iter_mut().find(|b| b.table == *parent) else { return Ok(HeldRows::new(self.space.clone())) };
        before.matched(&done.fk.referenced, values)
    }

    /// [§11.8 GR3b ii, GR4] Whether row `row` of a foreign key (`name`),
    /// which matched the referenced rows `associated` before the statement,
    /// is a unique matching row of `parent`, deleted or updated. It is so
    /// if no other of them is still associated with it. Its association
    /// with `parent` is then dropped if `drop`.
    fn unique(
        &mut self,
        (name, row): (&QualifiedName, RowId),
        associated: &mut HeldRows<RowId>,
        parent: RowId,
        drop: bool,
    ) -> Result<bool> {
        let mut unique = true;
        let dropped = &self.dropped;
        associated.visit(&mut |a| {
            if unique && *a != parent {
                unique = dropped.contains(&association(name, row, *a))?;
            }
            Ok(())
        })?;
        if drop {
            self.dropped.insert(&association(name, row, parent), &[])?;
        }
        Ok(unique)
    }

    /// [§11.8 GR7] Records the values `row` gives `columns` of row `id` of
    /// `table`, by its foreign key `name`. It is refused if one was given
    /// another, distinct, value before in the statement.
    fn give(&mut self, (name, table, id): (&QualifiedName, &QualifiedName, RowId), row: &Row, columns: &[usize]) -> Result<()> {
        for &c in columns {
            let given = row.get(c).unwrap_or(&Value::Null);
            let at = given_key(table, id, c);
            if let Some(record) = self.given.get(&at)?
                && !same_value(&record_value(&record, &self.space.types)?, given)
            {
                return Err(SqlError::new(
                    Code::Constraint,
                    format!("[ISO/IEC 9075:1992 §11.8 GR7] a column of a row of {table} is given two distinct values in one statement"),
                )
                .with_state(SqlState::TRIGGERED_DATA_CHANGE_VIOLATION)
                .about(Subject::constraint(name.parts(), table.parts())));
            }
            self.given.insert(&at, &value_record(given))?;
        }
        Ok(())
    }
}

/// The key of the value given column `column` of row `id` of `table`
/// [GR7]. It is the table's name, the row's id and the column.
fn given_key(table: &QualifiedName, id: RowId, column: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_str(&table.auth);
    out.put_str(&table.ident);
    out.put_u64(id);
    out.put_u64(u64::try_from(column).unwrap_or(u64::MAX));
    out
}

/// The key of the association of row `row` of foreign key `name` with
/// referenced row `parent` [GR4].
fn association(name: &QualifiedName, row: RowId, parent: RowId) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_str(&name.auth);
    out.put_str(&name.ident);
    out.put_u64(row);
    out.put_u64(parent);
    out
}

/// `v` as a map holds it.
fn value_record(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    put_value(&mut out, v);
    out
}

/// The value `record` holds, its type found among `types` if beyond the
/// standard.
fn record_value(record: &[u8], types: &TypeRegistry) -> Result<Value> {
    let mut r = Reader::new(record, "given value").with_types(types);
    let found = value(&mut r)?;
    r.finish()?;
    Ok(found)
}

/// [§11.8 GR4] Whether the association of a row whose referencing values
/// are `values` with a referenced row whose values were `key` is dropped.
/// It is if the referenced row was deleted (`new` is none), or updated to
/// a distinct value in a column whose referencing value is not null.
fn dropped_by(values: &[Value], key: &[Value], new: Option<&[Value]>) -> bool {
    let Some(new) = new else { return true };
    values.iter().zip(key).zip(new).any(|((v, was), now)| !v.is_null() && !same_value(was, now))
}

/// `row`, a row matching `old` by `fk`, with `action` done to its
/// referencing columns, and the columns it gave values to. If `updated`,
/// `new` holds the referenced values now. `defaults` holds the defaults
/// of its table's columns.
fn acted(
    (fk, action, defaults): (&ForeignKey, ReferentialAction, &Row),
    row: &Row,
    (old, new, updated): (&Row, Option<&[Value]>, bool),
) -> (Row, Vec<usize>) {
    let mut changed = row.clone();
    let mut columns = Vec::new();
    for (j, (&c, &r)) in fk.columns.iter().zip(&fk.referenced).enumerate() {
        let new_value = new.and_then(|k| k.get(j)).cloned();
        let was = old.get(r).cloned().unwrap_or(Value::Null);
        let unchanged = new_value.as_ref().is_some_and(|v| same_value(v, &was));
        // [GR6b] With PARTIAL, an update acts on a column not null that
        // corresponds to one changed.
        let null_here = row.get(c).is_none_or(Value::is_null);
        if updated && fk.match_type == MatchType::Partial && (null_here || unchanged) {
            continue;
        }
        let value = match action {
            // [GR6a i, GR6b i] The new value of the referenced column.
            ReferentialAction::Cascade => new_value.unwrap_or(Value::Null),
            // [GR5a ii, GR6a ii 1] Without MATCH FULL, only a column that
            // changed is set. [GR6a ii 2] With it, each is.
            ReferentialAction::SetNull => {
                if updated && fk.match_type == MatchType::Simple && unchanged {
                    continue;
                }
                Value::Null
            }
            // [GR5a iii, GR6a iii] The default, of the column that
            // corresponds to one changed.
            ReferentialAction::SetDefault => {
                if updated && unchanged {
                    continue;
                }
                defaults.get(c).cloned().unwrap_or(Value::Null)
            }
            ReferentialAction::NoAction | ReferentialAction::Restrict => continue,
        };
        if let Some(slot) = changed.get_mut(c) {
            *slot = value;
        }
        columns.push(c);
    }
    (changed, columns)
}

impl State {
    /// Whether a foreign key of `child`, its own or a supertable's, has a
    /// referential action, by which a change to the table it references
    /// may give values to `child`'s rows or delete them [§11.8 GR5, GR6].
    fn acts_on(&self, child: &QualifiedName) -> bool {
        self.foreign_keys_of(child)
            .into_iter()
            .any(|(_, fk)| fk.on_delete != ReferentialAction::NoAction || fk.on_update != ReferentialAction::NoAction)
    }
}
