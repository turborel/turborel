//! \[DESIGN\] A cursor's specification compiled. It is bound, optimized and
//! planned, to run or to be shown as EXPLAIN shows it. For a cursor its
//! text makes updatable, the one table it reads is found too
//! [X3.135-1986 §8.3 SR4b].

mod located;
pub(super) mod plans_listed;

use super::prepared::Keeping;
use super::{Session, State};
use crate::ast::CursorSpecification;
use crate::binder::{DescribedKey, OutColumn, described_key, family_in, member_plan};
use crate::catalog::QualifiedName;
use crate::error::{Result, Warnings};
use crate::exec::is_table_access;
use crate::logical::{LogicalPlan, fixed_outer};
use crate::optimizer::{INLINE_FUNCTIONS, MARK_JOINS, SEMI_JOINS, UNNEST_SUBQUERIES, plugged};
use crate::params::Params;
use crate::physical::{PhysicalPlanner, Plan, Seen};
use crate::value::Value;

/// A cursor's specification bound and planned. It holds its columns, its
/// bound plan as text if compiled to be shown, the optimizer's trace, and
/// its plans.
pub(super) struct Compiled {
    pub(super) columns: Vec<OutColumn>,
    /// [ISO/IEC 9075-2:2023 §4.27] The key of its rows, for a statement
    /// compiled to be shown or described. It is `None` for one compiled to
    /// run.
    pub(super) key: Option<DescribedKey>,
    pub(super) bound: String,
    pub(super) trace: Vec<&'static str>,
    pub(super) optimized: LogicalPlan,
    pub(super) physical: Plan,
}

/// Optimize a logical plan and choose its physical plan, to run.
pub(super) fn plan(st: &State, logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    plan_seen((st, &Seen::default()), logical)
}

/// As `plan`, of a statement that sees its tables' statistics as `seen`
/// throughout, its other plannings too (RULES.md D1089).
pub(super) fn plan_seen((st, seen): (&State, &Seen), logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    planned((st, seen), logical, PhysicalPlanner::new(st), None)
}

/// As `plan`, of a plan whose rows are a table's, read with their ids to
/// change them. Its subqueries are left nested and its functions invoked,
/// not inlined, so the plan stays an access to that table (RULES.md D318).
pub(super) fn plan_rows(st: &State, logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    rows_seen((st, &Seen::default()), logical)
}

/// As `plan_rows`, of a statement that sees its tables' statistics as
/// `seen` (RULES.md D1089).
fn rows_seen((st, seen): (&State, &Seen), logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    let (optimized, trace) = plugged::optimize((st, seen), logical, (None, ROW_ACCESS_OFF));
    let physical = PhysicalPlanner::new(st).plan_seeing(&optimized, Some(seen));
    (optimized, trace, physical)
}

/// As `plan_rows`, of the object rows of a searched UPDATE or DELETE. Here
/// a subquery may become a semi join, which keeps the table's rows alone,
/// so the table's index can be probed from a few values (RULES.md D775).
/// A plan that is no table access is planned again with the table's scan
/// located, so each row is followed by its id (`compiled/located.rs`). If
/// it cannot be located, it is planned as `plan_rows` plans it. A
/// subquery's outer references to a routine's variables are replaced by
/// their slots first (`fixed_outer`).
pub(super) fn plan_written(st: &State, logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    written_seen((st, &Seen::default()), logical)
}

/// As `plan_written`, of a statement that sees its tables' statistics as
/// `seen` throughout, its other plannings too (RULES.md D1089).
pub(super) fn written_seen((st, seen): (&State, &Seen), logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    let logical = fixed_outer(logical);
    let (optimized, trace) = plugged::optimize((st, seen), logical.clone(), (None, WRITTEN_ACCESS_OFF));
    let physical = PhysicalPlanner::new(st).plan_seeing(&optimized, Some(seen));
    if is_table_access(&physical) {
        return (optimized, trace, physical);
    }
    match located::located(optimized) {
        Some(found) => {
            let planned = PhysicalPlanner::new(st).plan_seeing(&found, Some(seen));
            (found, trace, planned)
        }
        None => rows_seen((st, seen), logical),
    }
}

/// As `plan_written`, its paths chosen by `values` and its `?`s left
/// slots, as `plan_slotted` plans a query (RULES.md D422). A probe may take
/// an expression of the slots that can raise (RULES.md D793).
pub(super) fn plan_written_slotted((st, seen): (&State, &Seen), logical: LogicalPlan, values: &[Value]) -> Plan {
    let logical = fixed_outer(logical);
    let (optimized, _) = plugged::optimize((st, seen), logical.clone(), (None, WRITTEN_ACCESS_OFF));
    let physical = PhysicalPlanner::slotted_raising(st, values).plan_seeing(&optimized, Some(seen));
    if is_table_access(&physical) {
        return physical;
    }
    let found = located::located(optimized).unwrap_or_else(|| plugged::optimize((st, seen), logical, (None, ROW_ACCESS_OFF)).0);
    PhysicalPlanner::slotted_raising(st, values).plan_seeing(&found, Some(seen))
}

/// The rules a plan of a table's rows read with their ids is optimized
/// without, which would join other tables' rows with them.
const ROW_ACCESS_OFF: &[&str] = &[SEMI_JOINS, MARK_JOINS, UNNEST_SUBQUERIES, INLINE_FUNCTIONS];

/// The rules the object rows of a searched UPDATE or DELETE are planned
/// without. They are those of `ROW_ACCESS_OFF` but the semi joins, which
/// keep the table's rows alone.
const WRITTEN_ACCESS_OFF: &[&str] = &[MARK_JOINS, UNNEST_SUBQUERIES, INLINE_FUNCTIONS];

/// As `plan`, an extension's optimizer rule skipped raising its warning
/// to `heard` (RULES.md D277).
pub(super) fn plan_heard(st: &State, logical: LogicalPlan, heard: Option<&Warnings>) -> (LogicalPlan, Vec<&'static str>, Plan) {
    planned((st, &Seen::default()), logical, PhysicalPlanner::new(st), heard)
}

/// As `plan`, of a prepared statement's plan with its slots. Its paths are
/// chosen by `values`, one execution's, and its probes hold the slots, so
/// that another execution may fill them (`physical/kept.rs`). The
/// statement sees its tables' statistics as `seen`, as it saw them
/// planning with its values (RULES.md D1089).
pub(super) fn plan_slotted((st, seen): (&State, &Seen), logical: LogicalPlan, values: &[Value]) -> Plan {
    planned((st, seen), logical, PhysicalPlanner::slotted(st, values), None).2
}

/// \[EXTENSION\] The physical plan of `optimized`, a statement's
/// optimized plan, each operator described as EXPLAIN shows it, which a
/// plan made to run is not. It is planned again only as STATEMENT_PLANS
/// lists a plan it lists for the first time (RULES.md D3573).
pub(super) fn described_physical(st: &State, optimized: &LogicalPlan) -> Plan {
    let seen = Seen::default();
    let physical = PhysicalPlanner::describing(st).plan_seeing(optimized, Some(&seen));
    crate::physical::transferred(st, &seen, crate::physical::parallel(st, &seen, physical))
}

/// \[EXTENSION\] As `described_physical`, of the plan of a table's rows
/// read to change them, which is not marked to run in parallel (RULES.md
/// D3578).
pub(super) fn described_rows(st: &State, optimized: &LogicalPlan) -> Plan {
    PhysicalPlanner::describing(st).plan_seeing(optimized, Some(&Seen::default()))
}

/// \[EXTENSION\] As `plan_slotted` of `values` if given, else as `plan`,
/// each operator described as EXPLAIN shows it. A kept query's plan is
/// planned so again only as STATEMENT_PLANS lists it (RULES.md D3578).
pub(super) fn described_query(st: &State, logical: LogicalPlan, values: Option<&[Value]>) -> Plan {
    let planner = values.map_or_else(|| PhysicalPlanner::describing(st), |v| PhysicalPlanner::slotted(st, v).shown());
    planned((st, &Seen::default()), logical, planner, None).2
}

/// \[EXTENSION\] As `plan_written_slotted` of `values` if given, else as
/// `plan_written`, each operator described as EXPLAIN shows it, as
/// `described_query` plans a kept query (RULES.md D3578).
pub(super) fn described_written(st: &State, logical: LogicalPlan, values: Option<&[Value]>) -> Plan {
    let seen = Seen::default();
    let planner = || values.map_or_else(|| PhysicalPlanner::describing(st), |v| PhysicalPlanner::slotted_raising(st, v).shown());
    let logical = fixed_outer(logical);
    let (optimized, _) = plugged::optimize((st, &seen), logical.clone(), (None, WRITTEN_ACCESS_OFF));
    let physical = planner().plan_seeing(&optimized, Some(&seen));
    if is_table_access(&physical) {
        return physical;
    }
    let found = located::located(optimized).unwrap_or_else(|| plugged::optimize((st, &seen), logical, (None, ROW_ACCESS_OFF)).0);
    planner().plan_seeing(&found, Some(&seen))
}

/// As `plan`, to show. Each operator of the physical plan is described, as
/// EXPLAIN shows it (`physical/shown.rs`).
fn described(st: &State, logical: LogicalPlan) -> (LogicalPlan, Vec<&'static str>, Plan) {
    planned((st, &Seen::default()), logical, PhysicalPlanner::describing(st), None)
}

/// `logical` optimized, by the built-in rules and the extensions', the
/// rules that fired, and the physical plan `planner` chooses for it, each
/// step seeing the tables' statistics as `seen` (RULES.md D1089).
fn planned(
    (st, seen): (&State, &Seen),
    logical: LogicalPlan,
    planner: PhysicalPlanner<'_>,
    heard: Option<&Warnings>,
) -> (LogicalPlan, Vec<&'static str>, Plan) {
    let (optimized, trace) = plugged::optimize((st, seen), logical, (heard, &[]));
    // [DESIGN] The parts worth running in parallel are marked (RULES.md
    // D291), then predicate transfer is planned over the chains outside
    // them (RULES.md D665).
    let physical = planner.plan_seeing(&optimized, Some(seen));
    let physical = crate::physical::transferred(st, seen, crate::physical::parallel(st, seen, physical));
    (optimized, trace, physical)
}

impl Session {
    /// `spec` compiled to be shown, as EXPLAIN shows it. It holds its plan
    /// as bound, as text, and each operator of its physical plan described.
    pub(super) fn compile(&self, st: &State, spec: &CursorSpecification, params: &Params) -> Result<Compiled> {
        let (columns, logical) = self.cursor_bound(st, spec, params, None)?;
        let bound = logical.explain();
        let key = Some(described_key(st, &logical));
        let (optimized, trace, physical) = described(st, logical);
        Ok(Compiled { columns, key, bound, trace, optimized, physical })
    }

    /// [X3.135-1986 §8.3 SR4b; ISO/IEC 9075:1992 §13.1 SR5, §7.9 SR12] The
    /// compiled specification of a cursor its text makes updatable, and
    /// the one table it reads. It is `None`, and the cursor read-only, if a
    /// subquery of its WHERE clause reads that table too \[SR12d\], or a
    /// column of it has no counterpart in that table [ISO/IEC 9075-2:2023
    /// §7.16 SR25c].
    pub(super) fn updatable_plan(
        &self,
        st: &State,
        spec: &CursorSpecification,
        params: &Params,
        keeping: Option<&Keeping<'_>>,
    ) -> Result<Option<Updating>> {
        let (columns, logical) = self.cursor_bound(st, spec, params, keeping)?;
        // [ISO/IEC 9075-2:2023 §4.17.9] A typed table is read with its
        // proper subtables. Each member's rows are read by a plan of its
        // own, the table's own first, as the cursor's.
        let members = family_in(st, &logical).unwrap_or_default();
        let mut others: Vec<LogicalPlan> = (1..members.len()).map(|k| member_plan(logical.clone(), &members, k)).collect();
        let logical = if members.is_empty() { logical } else { member_plan(logical, &members, 0) };
        // [EXTENSION] A partitioned table is read with its partitions, each
        // by a plan of its own. The table itself holds no row (RULES.md
        // D156).
        let tree = super::partitions::partition_members(st, &logical).filter(|_| members.is_empty());
        let members = match tree.as_ref().and_then(|t| t.split_first()) {
            Some((table, leaves)) => {
                others = leaves.iter().map(|leaf| super::partitions::leaf_plan(logical.clone(), table, leaf)).collect();
                tree.clone().unwrap_or_default()
            }
            None => members,
        };
        let (optimized, trace, physical) = plan_rows(st, logical);
        let c = Compiled { columns, key: None, bound: String::new(), trace, optimized, physical };
        let Some(table) = only_table(&c.optimized) else { return Ok(None) };
        // [ISO/IEC 9075-2:2023 §7.16 SR25c] Every result column has a
        // counterpart in the table. None is an outer reference, nor an SQL
        // parameter's or variable's column \[SR17c\].
        if c.columns.iter().any(|col| col.origin.is_none()) {
            return Ok(None);
        }
        let mut subtables = Vec::new();
        for (member, other) in members.iter().skip(1).zip(others) {
            let (best, _, run) = plan_rows(st, other);
            if only_table(&best).as_ref() != Some(member) {
                return Ok(None);
            }
            subtables.push((member.clone(), run));
        }
        Ok(Some(Updating { compiled: c, table, subtables }))
    }
}

/// The one table `optimized` reads but in a subquery, if it reads one.
fn only_table(optimized: &LogicalPlan) -> Option<QualifiedName> {
    let read = optimized.subquery_tables();
    let own: Vec<QualifiedName> = optimized.tables().into_iter().filter(|t| !read.contains(t)).collect();
    let [table] = own.as_slice() else { return None };
    Some(table.clone())
}

/// The compiled specification of an updatable cursor, and what it reads.
/// That is its one table, by `compiled`'s plan, and, for a typed or
/// partitioned table, each subtable or partition by a plan of its own.
pub(super) struct Updating {
    pub(super) compiled: Compiled,
    pub(super) table: QualifiedName,
    pub(super) subtables: Vec<(QualifiedName, Plan)>,
}
