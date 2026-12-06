//! \[DESIGN\] (RULES.md D1605) A lateral derived table's query planned
//! once, each outer reference a slot, so a part's threads and the members
//! of its replica group run it for each of their rows.
//!
//! A lateral derived table that references a table before it is bound as a
//! collection derived table of one collection, the multiset its query's
//! subquery gathers of the ROWs of its rows (RULES.md D778). Its subquery
//! runs again for each row, planned with the row's values, as the runner
//! runs any correlated subquery (RULES.md D675). That runs on the
//! statement's thread alone, as no worker evaluates a subquery. Here the
//! query below the gathering is planned with each outer reference a slot
//! of its declared type, as a prepared statement's `?` is, so that one plan
//! fills its slots from any row and needs no planner where it runs. It is
//! made only if a worker or a member runs it alone. Its plan is pure, as
//! unnesting judges a plan it moves (`optimizer::unnesting::plan_pure`),
//! holds no subquery and no `?` of its statement, and is of the nodes a
//! fragment writes, scans, index scans, nearest reads, filters,
//! projections, sorts, limits and groupings of plain set functions.

use std::sync::Arc;

use super::super::{Built, PhysicalPlanner, Plan};
use crate::functions::COLLECT;
use crate::logical::{AggCall, Cond, Expr, Lateral, LogicalPlan, Slot, Unnest, map_plan_exprs};
use crate::optimizer::RuleContext;
use crate::storage::cost_of;
use crate::value::{DataType, Value};

#[cfg(test)]
mod tests;

/// \[DESIGN\] How deep the inner plan is walked (RULES.md R-CF-6). It is
/// deeper than any plan the binder makes nests.
const MAX_DEPTH: usize = 1024;

impl PhysicalPlanner<'_> {
    /// `u` over its input planned, `input`, with its query planned once
    /// with slots if it can be (`lateral`). A function apart from
    /// `unnest`, so the frame planning recurs through holds no plan of it
    /// (`physical/nodes.rs`).
    #[inline(never)]
    pub(in crate::physical) fn laterally(&self, u: &Unnest<LogicalPlan>, input: Plan) -> Built {
        let mut planned = u.with_input(|_| input);
        planned.lateral = self.lateral(u);
        Built::unordered(Plan::Unnest(Box::new(planned)))
    }

    /// \[DESIGN\] (RULES.md D1605) `u`'s query planned once with its outer
    /// references as slots, if `u` is a lateral derived table's and a
    /// worker runs that plan alone. None of any other.
    fn lateral(&self, u: &Unnest<LogicalPlan>) -> Option<Arc<Lateral>> {
        let (subquery, gathered, rows, width) = gathering(u)?;
        if subquery.outer.iter().any(has_dynamic) || !crate::optimizer::unnesting::plan_pure(rows) {
            return None;
        }
        let types = subquery.outer.iter().map(|e| self.expr_type(e, &u.input)).collect::<Option<Vec<DataType>>>()?;
        let mut held = true;
        let slotted = map_plan_exprs(rows.clone(), &mut |e| {
            held = held && !has_dynamic(&e) && e.all_subqueries().is_empty();
            slotted(e, &types)
        });
        if !held {
            return None;
        }
        let seen = super::super::Seen::default();
        let (optimized, _) = self.db.optimizer.optimize(slotted, &RuleContext { db: self.db, seen: &seen });
        // The plan is made as a prepared statement's is of its values, each
        // slot's stand-in a value of its type, so a comparison with a slot
        // probes an index, the slot noted to be placed as each row runs
        // (RULES.md D45, D610). A type with no such value stands in by a
        // null, as a vector does, whose nearest read fills its slot as it
        // opens.
        let stand_ins: Vec<Value> = types.iter().map(|t| super::super::indexed::sample(t).unwrap_or(Value::Null)).collect();
        let inner = PhysicalPlanner::slotted(self.db, &stand_ins).plan_seeing(&optimized, Some(&seen));
        if !alone(&inner, types.len(), 0) {
            return None;
        }
        let (cost, given) = (run_cost(&inner, 0).max(1.0_f64), inner.est().unwrap_or(1.0_f64).max(0.0_f64));
        let slots = subquery.outer.clone();
        let keyed = keyed(&inner, 0);
        Some(Arc::new(Lateral { inner, slots, width, gathered: Some(gathered.clone()), cost, rows: given, keyed }))
    }
}

/// Of `u`, a lateral derived table's, its subquery, the set function its
/// subquery gathers by, the plan of the query's rows below it, and the
/// columns of each row it gathers. That is COLLECT, neither DISTINCT nor
/// filtered, of the ROW of the ROW of the first columns of those rows,
/// spread over as many columns (`binder/subquery/lateral.rs`). None of any
/// other.
fn gathering(u: &Unnest<LogicalPlan>) -> Option<(&crate::logical::Subquery, &AggCall, &LogicalPlan, usize)> {
    let plain = u.json.is_none() && u.graph.is_none() && !u.ordinality;
    let ([Expr::Subquery(subquery, 0)], [Some(width)], true) = (u.collections.as_slice(), u.spread.as_slice(), plain) else {
        return None;
    };
    let LogicalPlan::Aggregate { groups, aggs, seeds, input, .. } = &subquery.plan else { return None };
    let ([agg], true) = (aggs.as_slice(), groups.is_empty() && seeds.is_empty()) else { return None };
    let single = !agg.distinct && agg.filter.is_none() && agg.distribution.is_none();
    let Some(Expr::Call(_, outer)) = &agg.arg else { return None };
    let [Expr::Call(_, columns)] = outer.as_slice() else { return None };
    let leading =
        columns.len() == *width && columns.iter().enumerate().all(|(at, c)| if let Expr::Column(n) = c { *n == at } else { false });
    let collected = agg.func.0.name() == COLLECT && agg.func.0.gathers();
    (single && leading && collected && !subquery.outer.is_empty()).then_some((&**subquery, agg, &**input, *width))
}

/// `e`, each outer reference the slot of its place, of its type of `types`.
fn slotted(e: Expr, types: &[DataType]) -> Expr {
    if let Expr::Outer(index, name) = e {
        return types.get(index).map_or(Expr::Outer(index, name), |t| Expr::Dynamic(Slot { index, data_type: t.clone(), at: 0 }));
    }
    e.map_children(&mut |child| slotted(child, types))
}

/// Whether `e` holds a slot, a `?` of its statement.
fn has_dynamic(e: &Expr) -> bool {
    let mut found = matches!(e, Expr::Dynamic(_));
    e.for_each_child(&mut |child| found = found || has_dynamic(child));
    found
}

/// \[DESIGN\] (RULES.md D1605) Whether a worker or a member runs `plan`,
/// a lateral's inner plan of `slots` slots, alone, `depth` below its top.
/// Each node is one a fragment writes, and each expression reads no
/// subquery and no outer reference, invokes no routine, takes no
/// sequence's value, calls only functions that always give the same
/// result, and holds no slot but its row's.
fn alone(plan: &Plan, slots: usize, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return false;
    }
    let deeper = depth.saturating_add(1);
    let pure = |e: &Expr| calm(e, slots);
    match plan {
        Plan::SeqScan { located, .. } => !located,
        Plan::IndexScan { located, decided, slots: placed, runs, .. } => {
            let calm_slots = placed.iter().all(|s| s.slot.index < slots && s.expr.as_deref().is_none_or(pure));
            !located && calm_slots && runs.is_empty() && decided.as_ref().is_none_or(|d| calm_cond(&d.cond, slots))
        }
        Plan::Nearest(read) => !read.located && pure(&read.measure) && read.condition.as_ref().is_none_or(|c| calm_cond(c, slots)),
        Plan::Filter { cond, input, .. } => calm_cond(cond, slots) && alone(input, slots, deeper),
        Plan::Project { exprs, input, .. } => exprs.iter().all(pure) && alone(input, slots, deeper),
        Plan::Sort { input, .. } => alone(input, slots, deeper),
        Plan::Limit { limit, input, .. } => limit.exprs().all(pure) && alone(input, slots, deeper),
        Plan::Aggregate { aggs, seeds, first, input, .. } => {
            let simple = |a: &AggCall| !a.distinct && a.filter.is_none() && a.distribution.is_none() && a.arg.as_ref().is_none_or(pure);
            seeds.is_empty() && first.is_none() && aggs.iter().all(simple) && alone(input, slots, deeper)
        }
        Plan::Product { .. }
        | Plan::HashJoin { .. }
        | Plan::OuterJoin { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::SemiJoin(_)
        | Plan::MarkJoin(_)
        | Plan::Distinct { .. }
        | Plan::SetOp { .. }
        | Plan::System { .. }
        | Plan::Values { .. }
        | Plan::Append { .. }
        | Plan::MergeAppend { .. }
        | Plan::Recursive { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Unnest(_)
        | Plan::Window { .. }
        | Plan::Recognize { .. }
        | Plan::Polymorphic(_)
        | Plan::Parallel(_)
        | Plan::Counted(_)
        | Plan::Transfer(_)
        | Plan::Shared(_) => false,
    }
}

/// Whether a worker evaluates `e` alone, of an inner plan of `slots`
/// slots (`alone`).
fn calm(e: &Expr, slots: usize) -> bool {
    let own = match e {
        Expr::Subquery(..) | Expr::Invoked(_) | Expr::NextValue(_) | Expr::Outer(..) | Expr::Domain(..) => false,
        Expr::Dynamic(slot) => slot.index < slots,
        Expr::Call(f, _) => f.0.deterministic(),
        Expr::Case(whens, _) => whens.iter().all(|(c, _)| calm_cond(c, slots)),
        Expr::Truth(c) => calm_cond(c, slots),
        Expr::Column(_) | Expr::Const(_) | Expr::Neg(_) | Expr::Arith(..) | Expr::Cast(..) | Expr::SortKey(..) | Expr::Warned(..) => true,
    };
    let mut children = true;
    e.for_each_child(&mut |child| children = children && calm(child, slots));
    own && children
}

/// Whether a worker evaluates `c` alone, as `calm` says of expressions.
fn calm_cond(c: &Cond, slots: usize) -> bool {
    let mut all = c.subqueries().is_empty();
    c.for_each_expr(&mut |e| all = all && calm(e, slots));
    all
}

/// Whether `plan`, an inner plan `alone` takes, places a slot in an
/// index's probe or reads nearest rows, `depth` below its top.
fn keyed(plan: &Plan, depth: usize) -> bool {
    if depth >= MAX_DEPTH {
        return true;
    }
    if let Plan::IndexScan { slots, .. } = plan {
        return !slots.is_empty();
    }
    if let Plan::Filter { input, .. }
    | Plan::Project { input, .. }
    | Plan::Sort { input, .. }
    | Plan::Limit { input, .. }
    | Plan::Aggregate { input, .. } = plan
    {
        return keyed(input, depth.saturating_add(1));
    }
    // A nearest read, and any node `alone` refuses.
    !matches!(plan, Plan::SeqScan { .. })
}

/// What a run of the inner plan `plan` costs, in rows read, as its reads
/// were priced, `depth` below its top. A nearest read, an index scan and a
/// table's scan cost what the planner priced them.
fn run_cost(plan: &Plan, depth: usize) -> f64 {
    if depth >= MAX_DEPTH {
        return 0.0_f64;
    }
    if let Plan::SeqScan { cost, .. } | Plan::IndexScan { cost, .. } = plan {
        return *cost;
    }
    if let Plan::Nearest(read) = plan {
        return read.cost;
    }
    if let Plan::Filter { input, .. }
    | Plan::Project { input, .. }
    | Plan::Sort { input, .. }
    | Plan::Limit { input, .. }
    | Plan::Aggregate { input, .. } = plan
    {
        return run_cost(input, depth.saturating_add(1));
    }
    // No other node is in a plan `alone` takes.
    cost_of(1)
}
