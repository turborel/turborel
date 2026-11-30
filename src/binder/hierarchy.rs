//! [ISO/IEC 9075-2:2023 §4.17.9, §7.6 GR2c] A typed table read with its
//! proper subtables. Each table of a hierarchy keeps its own rows. A row
//! of a proper subtable has its superrow in the table, made of its values
//! of the table's columns. Those are the subtable's first columns, each
//! inherited column at the place of its supercolumn [§11.3 SR11d vi, SR11i].
//! The table named without ONLY is read as its own rows and, after them,
//! each proper subtable's rows cut to those columns. With ONLY it is read
//! as its own rows alone [GR2c i] (RULES.md D81).

use super::FromItem;
use super::views::Source;
use crate::catalog::{QualifiedName, TableDesc, Who, applicable, proper_subtables, proper_supertables};
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::logical::{Expr, LogicalPlan, SetOp};

/// [ISO/IEC 9075-2:2023 §7.6 AR1b ii 2, §14.9 AR1b ii, §14.14 AR1b ii] That
/// `who` may name the table `desc` with ONLY, as `clause` requires. For a
/// typed table, its privileges include SELECT WITH HIERARCHY OPTION on
/// the table or a proper supertable. \[DESIGN\] A table not typed has no
/// subtable, and that option is never held on it, so ONLY needs no
/// further privilege there (RULES.md D81).
///
/// # Errors
///
/// SQLCODE -104 if they do not.
pub fn only_allowed(db: &State, who: Who<'_>, desc: &TableDesc, clause: &str) -> Result<()> {
    if desc.typed.is_none() {
        return Ok(());
    }
    let mut tables = std::iter::once(desc.name.clone()).chain(proper_supertables(&*db.catalog, &desc.name));
    if tables.any(|t| applicable(&*db.catalog, who, &t).0.typed.hierarchy) {
        return Ok(());
    }
    Err(SqlError::new(
        Code::Privilege,
        format!(
            "[ISO/IEC 9075-2:2023 {clause}] {} holds SELECT WITH HIERARCHY OPTION on no supertable of {}, so it names it with ONLY",
            who.auth, desc.name
        ),
    ))
}

/// Of the table `name` of `desc`, whose rows come from `source`, named
/// with ONLY if `only`. They are its proper subtables if it is a typed
/// base table read without ONLY, else none.
pub(super) fn family_of(db: &State, (name, desc, source): (&QualifiedName, &TableDesc, &Source), only: bool) -> Vec<QualifiedName> {
    if only || desc.typed.is_none() || !matches!(source, Source::Table) {
        return Vec::new();
    }
    proper_subtables(&*db.catalog, name)
}

/// The rows of `it`, a typed table with proper subtables, its columns
/// named `names`, the query using those at `needed`. They are its own
/// rows, then each subtable's superrows.
pub(super) fn family_plan(db: &State, it: &FromItem, names: &[String], needed: &[usize]) -> LogicalPlan {
    let width = names.len();
    let own = LogicalPlan::Scan { table: it.table.clone(), names: names.to_vec(), needed: needed.to_vec(), located: false };
    it.family.iter().fold(own, |plan, sub| {
        let columns = db.catalog.table(sub).map_or_else(|| names.to_vec(), |d| d.columns.iter().map(|c| c.name.clone()).collect());
        let scan = LogicalPlan::Scan { table: sub.clone(), names: columns, needed: needed.to_vec(), located: false };
        let superrows = LogicalPlan::Project { exprs: (0..width).map(Expr::Column).collect(), input: Box::new(scan) };
        LogicalPlan::SetOp { op: SetOp::Union, all: true, compared: None, left: Box::new(plan), right: Box::new(superrows) }
    })
}

/// [ISO/IEC 9075-2:2023 §7.16 SR25, §15.6 GR9] Of the plan of an updatable
/// cursor over a typed table read with its proper subtables, the tables of
/// the family it reads, the typed table first. They are the members whose
/// rows the cursor covers, each read by a plan of its own (`member_plan`).
/// None of a plan that reads no such family.
#[must_use]
pub fn family_in(db: &State, plan: &LogicalPlan) -> Option<Vec<QualifiedName>> {
    if let Some(tables) = family_tables(plan)
        && tables.first().is_some_and(|t| db.catalog.table(t).is_some_and(|d| d.typed.is_some()))
        && tables.get(1..) == tables.first().map(|t| proper_subtables(&*db.catalog, t)).as_deref()
    {
        return Some(tables);
    }
    plan.inputs().find_map(|input| family_in(db, input))
}

/// The tables a UNION ALL that `family_plan` made reads, in its order. Its
/// own scan's comes first, then each subtable's under its projection. The
/// UNION ALL is walked down its left operands in a loop, not by recursion,
/// as a hierarchy may have any number of subtables (RULES.md R-CF-6).
fn family_tables(plan: &LogicalPlan) -> Option<Vec<QualifiedName>> {
    let mut tables = Vec::new();
    let mut at = plan;
    while let LogicalPlan::SetOp { op: SetOp::Union, all: true, compared: None, left, right } = at {
        let LogicalPlan::Project { input, .. } = &**right else { return None };
        let LogicalPlan::Scan { table, .. } = &**input else { return None };
        tables.push(table.clone());
        at = &**left;
    }
    let LogicalPlan::Scan { table, .. } = at else { return None };
    tables.push(table.clone());
    tables.reverse();
    Some(tables)
}

/// `plan` with the UNION ALL that reads the family `members` (`family_in`)
/// replaced by its arm of member `k`. That arm reads the typed table's own
/// rows, or a subtable's superrows.
#[must_use]
pub fn member_plan(plan: LogicalPlan, members: &[QualifiedName], k: usize) -> LogicalPlan {
    if family_tables(&plan).is_some_and(|t| t.len() > 1 && t == members) {
        return arm(plan, members.len(), k);
    }
    plan.map_inputs(|input| member_plan(input, members, k))
}

/// Arm `k` of the `n` of a UNION ALL `family_plan` made. It is found down
/// the left operands in a loop, not by recursion (RULES.md R-CF-6).
fn arm(mut plan: LogicalPlan, mut n: usize, k: usize) -> LogicalPlan {
    loop {
        let LogicalPlan::SetOp { left, right, .. } = plan else { return plan };
        if n < 2 {
            return LogicalPlan::SetOp { op: SetOp::Union, all: true, compared: None, left, right };
        }
        if k.saturating_add(1) == n {
            return *right;
        }
        (plan, n) = (*left, n.saturating_sub(1));
    }
}
