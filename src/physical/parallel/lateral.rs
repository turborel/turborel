//! \[DESIGN\] (RULES.md D1605) A lateral derived table as a step of a
//! part's pipeline, cut by the rows of its input.
//!
//! A lateral derived table whose query is planned once with slots
//! (`physical/nodes/lateral.rs`) is a step of the pipeline of its input,
//! as a filter is, if a worker evaluates alone the expressions its slots
//! take and its join condition. Each morsel's rows are taken through it
//! by the thread or member that reads the morsel, each running the query
//! for each of its rows. Its input may also be a list of rows of
//! constants, cut by their places, as a batch of query vectors is.
//!
//! A run costs what its inner plan was priced, in rows read, so a row of
//! its input costs as many rows of the part's work. The part is priced by
//! that work, its degree of it, and each morsel holds as many of its input's
//! rows as make a morsel's work (`work_rows`), its index joins' probes
//! counted too (RULES.md D3989). The members it spreads to
//! are priced by it too (`parallel/spread.rs`).

use super::{calm, calm_cond, rows_of, stream_in};
use crate::db::State;
use crate::logical::{Expr, Lateral, Unnest};
use crate::physical::Plan;
use crate::storage::cost_of;

/// \[DESIGN\] How deep a pipeline is walked for its lateral steps
/// (RULES.md R-CF-6). It is deeper than any plan the binder makes nests.
const MAX_DEPTH: usize = 1024;

/// The rows of work of the stream that `u` is a step of, if it is one,
/// its input's filters' subqueries judged of `db`'s tables if given. They
/// are its input's rows, each as many as a run of its query costs.
pub(super) fn stream(u: &Unnest<Plan>, db: Option<&State>) -> Option<usize> {
    let lateral = u.lateral.as_ref()?;
    let calm_step = lateral.slots.iter().all(calm) && u.outer.as_ref().is_none_or(calm_cond);
    if !calm_step {
        return None;
    }
    let rows = constant_rows(&u.input).or_else(|| stream_in(&u.input, db))?;
    Some(rows.saturating_mul(per_row(lateral)))
}

/// The rows of `plan` if it is a list of rows of constant expressions,
/// each cut by its place. An expression is constant if it reads no
/// column and is calm, as a query vector's constructor of its text is.
pub(crate) fn constant_rows(plan: &Plan) -> Option<usize> {
    let Plan::Values { rows, .. } = plan else { return None };
    rows.iter().flatten().all(constant).then_some(rows.len())
}

/// Whether `e` reads no column and a worker evaluates it alone.
fn constant(e: &Expr) -> bool {
    let mut all = !matches!(e, Expr::Column(_)) && calm(e);
    e.for_each_child(&mut |child| all = all && constant(child));
    all
}

/// The rows of work a row of a lateral step's input costs, what a run of
/// its query was priced, at least one.
fn per_row(lateral: &Lateral) -> usize {
    rows_of(lateral.cost).max(1)
}

/// \[DESIGN\] (RULES.md D1605) The rows of the stream `plan`'s input a
/// morsel holds, of a morsel of `rows` rows of work. Each lateral step
/// makes a row of its input as many rows of work as a run of its query
/// costs, so the morsel holds that many fewer, at least one.
pub(crate) fn work_rows(plan: &Plan, rows: usize) -> usize {
    let lateral = rows.div_euclid(steps_cost(plan, 0)).max(1);
    // [DESIGN] (RULES.md D3989) Of a stream with index joins among its
    // steps, as many fewer as each row read costs probes.
    let read = super::stream(plan).map_or(0.0_f64, cost_of);
    let probes = 1.0_f64 + super::looped::probe_work(plan, read, 0);
    rows_of(cost_of(lateral) / probes).max(1)
}

/// The rows of work a row of the stream `plan`'s first table costs, the
/// product of its lateral steps' costs, `depth` below the part's top.
fn steps_cost(plan: &Plan, depth: usize) -> usize {
    if depth >= MAX_DEPTH {
        return 1;
    }
    let deeper = depth.saturating_add(1);
    if let Plan::Unnest(u) = plan {
        return u.lateral.as_ref().map_or(1, |l| per_row(l)).saturating_mul(steps_cost(&u.input, deeper));
    }
    if let Plan::Filter { input, .. }
    | Plan::Project { input, .. }
    | Plan::HashJoin { left: input, .. }
    | Plan::IndexJoin { left: input, .. } = plan
    {
        return steps_cost(input, deeper);
    }
    if let Plan::OuterJoin { left, .. } = plan {
        return steps_cost(left, deeper);
    }
    if let Plan::SemiJoin(s) = plan {
        return steps_cost(&s.left, deeper);
    }
    if let Plan::Counted(c) = plan {
        return steps_cost(&c.input, deeper);
    }
    1
}

/// Whether `plan` is a lateral step, which a limit over it may read
/// fewer rows of than it reads, as of a filter.
pub(super) fn filters(plan: &Plan) -> bool {
    if let Plan::Unnest(u) = plan { u.lateral.is_some() } else { false }
}
