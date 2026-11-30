//! [ISO/IEC 9075-2:2023 §14.12 GR6a, GR7] What a MERGE decided is done
//! here. Each clause's updates, deletes or inserts are made in the order
//! the clauses are written. A target row another transaction changed since
//! the snapshot is checked again (RULES.md D29). Then each row updated or
//! inserted is checked against the views WITH CHECK OPTION the MERGE
//! spans.

use std::collections::HashMap;

use super::super::assignment::{Assigned, check_option, set_columns_of};
use super::super::integrity::Effects;
use super::super::{Session, StatementContext, api};
use super::decide::{Merge, Planned, UPDATE_RULE, target_part};
use super::routed::Inserting;
use crate::binder::{BoundAction, BoundWhen};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::exec::{HeldRows, eval_cond};
use crate::logical::{Cond, Expr, Truth};
use crate::storage::{Row, RowId};
use crate::txn::Again;

/// [ISO/IEC 9075-2:2023 §14.12 GR7] The rule `check_option` cites.
const CHECK_RULE: &str = "ISO/IEC 9075-2:2023 §14.12 GR7";

/// The row written in place of each target row an update found in a
/// version another transaction committed since the snapshot. It is none
/// of a row left alone.
pub(super) type Rewritten = HashMap<RowId, Option<Row>>;

/// [GR6a] Does `planned`, clause by clause in order, into `effects`. It
/// gives the rows updates wrote in place of those planned. A clause an
/// INSTEAD OF trigger takes is given to it by `session`
/// (`merge/routed.rs`).
///
/// # Errors
///
/// A row's write fails, or a value of a row checked again does. A
/// trigger's errors.
pub(super) fn applied(
    (session, cx): (&Session, StatementContext<'_>),
    merge: &Merge<'_>,
    planned: &mut [Planned],
    effects: &mut Effects<'_>,
) -> Result<Rewritten> {
    let mut again = Rewritten::new();
    for (j, (clause, plan)) in merge.bound.clauses.iter().zip(planned.iter_mut()).enumerate() {
        if let Some(instead) = merge.route(j) {
            session.taken(cx, merge, instead, plan)?;
            continue;
        }
        let unplanned = || api("[DESIGN] a clause of a MERGE is not the clause of its plan");
        // [ISO/IEC 9075-2:2023 §15.19] Each clause's BEFORE triggers run as
        // its rows are decided, before they are written.
        if effects.triggered.is_some() {
            before_clause(cx, (merge, clause, j), plan, effects)?;
        }
        match plan {
            Planned::Updates(rows) => {
                let BoundWhen::Matched { condition, action: BoundAction::Update(set) } = clause else { return Err(unplanned()) };
                updates(cx, (merge, &mut again), (condition.as_ref(), set, j), rows, effects)?;
            }
            Planned::Deletes(rows) => {
                let BoundWhen::Matched { condition, .. } = clause else { return Err(unplanned()) };
                deletes(cx, merge, condition.as_ref(), rows, effects)?;
            }
            Planned::Inserts(target, rows) => inserts(cx, merge, *target, rows, effects)?,
        }
    }
    Ok(again)
}

/// [ISO/IEC 9075-2:2023 §15.8 GR2, §15.11 GR4, §15.14 GR5] Executes the
/// BEFORE triggers of `clause`, planned as `plan`. Its rows are left as
/// the triggers left them.
fn before_clause(
    cx: StatementContext<'_>,
    (merge, clause, j): (&Merge<'_>, &BoundWhen, usize),
    plan: &mut Planned,
    effects: &mut Effects<'_>,
) -> Result<()> {
    // A trigger sees the whole row of each row of a table of T's family
    // [ISO/IEC 9075-2:2023 §4.17.9].
    let target = |joined: &Row, id: RowId| merge.whole(cx, (joined, id), target_part(merge, joined)?);
    match plan {
        Planned::Updates(rows) => {
            let BoundWhen::Matched { action: BoundAction::Update(set), .. } = clause else { return Ok(()) };
            let columns = set_columns_of(set, generated_of(merge, j));
            for table in tables_of(merge) {
                let mut changes = HeldRows::new(cx.st.list_space());
                rows.visit(&mut |(id, joined, new)| {
                    if merge.member(joined)? == table { changes.push((*id, target(joined, *id)?, new.clone())) } else { Ok(()) }
                })?;
                let mut altered = effects.before_update(cx, (table, &columns), changes)?.into_iter();
                let mut out = HeldRows::new(cx.st.list_space());
                for row in std::mem::replace(rows, HeldRows::new(cx.st.list_space())) {
                    let (id, joined, new) = row?;
                    let new = if merge.member(&joined)? == table {
                        altered.next().ok_or_else(|| api("[DESIGN] a BEFORE trigger lost a row of a MERGE"))??.2
                    } else {
                        new
                    };
                    out.push((id, joined, new))?;
                }
                *rows = out;
            }
        }
        Planned::Deletes(rows) => {
            for table in tables_of(merge) {
                let mut olds = HeldRows::new(cx.st.list_space());
                rows.visit(&mut |(id, joined)| {
                    if merge.member(joined)? == table { olds.push((*id, target(joined, *id)?)) } else { Ok(()) }
                })?;
                effects.before_delete(cx, table, &mut olds)?;
            }
        }
        Planned::Inserts(at, rows) => {
            let table = table_of(merge, *at)?.name();
            let given = std::mem::replace(rows, HeldRows::new(cx.st.list_space()));
            *rows = effects.before_insert(cx, table, given)?;
        }
    }
    Ok(())
}

/// A clause's search condition, its SET list and its place in the
/// statement.
type Clause<'c> = (Option<&'c Cond>, &'c [(usize, Option<Expr>)], usize);

/// [GR6a i 5] A WHEN MATCHED clause's updates, of search condition
/// `condition` and SET values `set`. A row another transaction changed is
/// written in the version it committed, if it still matches by the
/// clause, its values computed from it.
fn updates(
    StatementContext { st, tx }: StatementContext<'_>,
    (merge, again): (&Merge<'_>, &mut Rewritten),
    (condition, set, j): Clause<'_>,
    rows: &mut HeldRows<(RowId, Row, Row)>,
    effects: &mut Effects<'_>,
) -> Result<()> {
    let bound = merge.bound;
    let columns = set_columns_of(set, generated_of(merge, j));
    let assigned = Assigned { desc: &bound.desc, set, generated: generated_of(merge, j) };
    rows.visit(&mut |(id, joined, new)| {
        // [ISO/IEC 9075-2:2023 §4.17.9] The table of T's family the row is of.
        let table = merge.member(joined)?;
        // [GR6a i 4] A row changed through a cursor is a cursor operation conflict.
        effects.cursors.acted_on(table, *id);
        // [EXTENSION] A row whose key leaves its partition moves (RULES.md D155).
        if st.moves((&bound.table, table), new)? {
            return moved((StatementContext { st, tx }, merge, condition), (table, *id, joined, new), (effects, &mut *again), &columns);
        }
        let mut recomputed = None;
        let mut recheck = |newest: &Row| {
            let Some(rejoined) = still_matched(merge, condition, newest, joined)? else { return Ok(Again::Skip) };
            let row = assigned.candidate((newest, &rejoined), (UPDATE_RULE, merge.runner))?;
            recomputed = Some(row.clone());
            Ok(Again::Update(row))
        };
        match st.rewrite_row(tx, (table, *id), Some(new), &mut recheck)? {
            Some(old) => {
                effects.updated(table, *id, (old, recomputed.as_ref().unwrap_or(new)), &columns)?;
                if let Some(row) = recomputed {
                    again.insert(*id, Some(row));
                }
            }
            None => {
                again.insert(*id, None);
            }
        }
        Ok(())
    })
}

/// \[EXTENSION\] Row `id` of the partition `table`, joined as `joined`,
/// updated to `new` by a WHEN MATCHED clause of search condition
/// `condition`, with its key now another partition's (RULES.md D155). It
/// is deleted, then inserted where the target routes it. It is left alone
/// if another transaction changed it so it no longer matches.
fn moved(
    (cx, merge, condition): (StatementContext<'_>, &Merge<'_>, Option<&Cond>),
    (table, id, joined, new): (&QualifiedName, RowId, &Row, &Row),
    (effects, again): (&mut Effects<'_>, &mut Rewritten),
    columns: &[usize],
) -> Result<()> {
    let mut recheck =
        |newest: &Row| Ok(if still_matched(merge, condition, newest, joined)?.is_some() { Again::Delete } else { Again::Skip });
    let Some(old) = cx.st.rewrite_row(cx.tx, (table, id), None, &mut recheck)? else {
        again.insert(id, None);
        return Ok(());
    };
    let (leaf, moved, new) = cx.st.insert_moved(cx.tx, &merge.bound.table, new)?;
    effects.moved((table, id, old), (&leaf, moved, &new), columns)
}

/// [GR6a i 7] A WHEN MATCHED clause's deletes, of search condition
/// `condition`. A row another transaction changed is deleted in the
/// version it committed, if it still matches by the clause.
fn deletes(
    StatementContext { st, tx }: StatementContext<'_>,
    merge: &Merge<'_>,
    condition: Option<&Cond>,
    rows: &mut HeldRows<(RowId, Row)>,
    effects: &mut Effects<'_>,
) -> Result<()> {
    rows.visit(&mut |(id, joined)| {
        let table = merge.member(joined)?;
        // [GR6a i 4] A row deleted through a cursor is a cursor operation conflict.
        effects.cursors.acted_on(table, *id);
        let mut recheck =
            |newest: &Row| Ok(if still_matched(merge, condition, newest, joined)?.is_some() { Again::Delete } else { Again::Skip });
        if let Some(old) = st.rewrite_row(tx, (table, *id), None, &mut recheck)? {
            effects.deleted(table, *id, old)?;
        }
        Ok(())
    })
}

/// [GR6a ii 8] A WHEN NOT MATCHED clause's candidate rows inserted into
/// the `target`th of the MERGE's targets.
fn inserts(
    StatementContext { st, tx }: StatementContext<'_>,
    merge: &Merge<'_>,
    target: usize,
    rows: &mut HeldRows<Row>,
    effects: &mut Effects<'_>,
) -> Result<()> {
    let table = table_of(merge, target)?.name();
    // [EXTENSION] Each goes in the partition that holds it (RULES.md D155).
    rows.visit(&mut |row| st.insert_routed(tx, table, row).and_then(|(leaf, id)| effects.inserted(&leaf, id, row)))
}

/// [GR7] Checks each row `planned` updated or inserted, once all are
/// written, against the views WITH CHECK OPTION its update or insert
/// spans. Of a row another transaction changed since the snapshot, the row
/// written in its place is checked (`again`), and none of a row left
/// alone.
///
/// # Errors
///
/// SQLSTATE 44000 if a row is not in such a view. The error of a held row
/// that cannot be read back.
pub(super) fn checked(merge: &Merge<'_>, planned: &mut [Planned], again: &Rewritten) -> Result<()> {
    let checks = &merge.bound.checks;
    for (j, plan) in planned.iter_mut().enumerate() {
        // [ISO/IEC 9075-2:2023 §11.32 SR19] No view WITH CHECK OPTION reads
        // a view whose trigger takes a clause.
        if merge.route(j).is_some() {
            continue;
        }
        match plan {
            Planned::Updates(rows) => {
                if checks.is_empty() {
                    continue;
                }
                let check = |row: &Row| check_option(checks, [row], (CHECK_RULE, merge.runner));
                rows.visit(&mut |(id, _, new)| match again.get(id) {
                    Some(None) => Ok(()),
                    Some(Some(row)) => check(row),
                    None => check(new),
                })?;
            }
            Planned::Inserts(target, rows) => {
                let target = table_of(merge, *target)?;
                if !target.checks().is_empty() {
                    rows.visit(&mut |row| check_option(target.checks(), [row], (CHECK_RULE, merge.runner)))?;
                }
            }
            Planned::Deletes(_) => {}
        }
    }
    Ok(())
}

/// The version `newest` of a target row, committed by another transaction
/// since the snapshot, joined to the source row of `joined`, if the ON
/// condition and `condition` both still hold of it (RULES.md D29).
fn still_matched(merge: &Merge<'_>, condition: Option<&Cond>, newest: &Row, joined: &Row) -> Result<Option<Row>> {
    // Of a row of a proper subtable, only its superrow's columns, T's, are joined.
    let width = merge.bound.desc.columns.len();
    let rejoined: Row = newest.iter().take(width).chain(joined.iter().skip(width)).cloned().collect();
    let holds = |c: &Cond| eval_cond(c, &rejoined, merge.runner).map(|t| t == Truth::True);
    if !holds(&merge.bound.on)? {
        return Ok(None);
    }
    let chosen = match condition {
        Some(c) => holds(c)?,
        None => true,
    };
    Ok(chosen.then_some(rejoined))
}

/// The tables of `merge`'s target rows. They are T, then each proper
/// subtable of it read with it.
fn tables_of<'m>(merge: &'m Merge<'_>) -> Vec<&'m QualifiedName> {
    std::iter::once(&merge.bound.table).chain(&merge.bound.members).collect()
}

/// The table the `at`th WHEN NOT MATCHED clause of `merge` inserts into.
/// One a trigger takes has none, because it is not written.
fn table_of<'m>(merge: &'m Merge<'_>, at: usize) -> Result<&'m super::super::write::Target> {
    merge
        .targets
        .get(at)
        .and_then(Inserting::table)
        .ok_or_else(|| api("[DESIGN] a WHEN NOT MATCHED clause of a MERGE written has no table"))
}

/// The generated columns the `j`th clause of `merge` writes, as it updates
/// rows (`BoundMerge::generated`).
fn generated_of<'m>(merge: &'m Merge<'_>, j: usize) -> &'m [(usize, Expr)] {
    merge.bound.generated.get(j).map_or(&[], Vec::as_slice)
}
