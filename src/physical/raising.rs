//! Whether a plan can raise an error of a General Rule as it runs.

use super::Plan;
use crate::functions::ColumnarKind;
use crate::logical::{AggCall, Cond, Expr, split_and};

impl Plan {
    /// Whether running it can raise an error of a General Rule (an
    /// overflow, a division by zero, a subquery's cardinality). It can
    /// through a condition or expression that can, or a set function, which
    /// can overflow. Reading a table can fail too, but that is the storage's
    /// failure, not the statement's. A set function can raise as its
    /// argument or filter can, or itself (`raises`).
    pub fn can_raise(&self) -> bool {
        match self {
            Plan::SeqScan { .. } | Plan::IndexScan { .. } | Plan::WorkTable { .. } | Plan::Transition { .. } => false,
            // Past EXECUTOR.MAX_ITERATIONS a recursive query is refused,
            // a system table may fail to make its rows, and a count not a
            // row count raises [ISO/IEC 9075-2:2023 §7.17 GR6b, GR7c]. A
            // polymorphic table function's component procedure may raise
            // any exception, and a nearest read computes its measure of
            // each row it refines.
            Plan::Recursive { .. } | Plan::System { .. } | Plan::Limit { .. } | Plan::Polymorphic(_) | Plan::Nearest(_) => true,
            Plan::Filter { cond, input, .. } => cond.can_raise() || input.can_raise(),
            Plan::Parallel(p) => p.input.can_raise(),
            Plan::Counted(c) => c.input.can_raise(),
            Plan::Shared(s) => s.input.can_raise(),
            Plan::Transfer(t) => t.input().is_some_and(Plan::can_raise),
            Plan::Project { exprs, input, .. } => exprs.iter().any(Expr::can_raise) || input.can_raise(),
            Plan::Aggregate { aggs, input, .. } => aggs.iter().any(raises) || input.can_raise(),
            Plan::Product { left, right, .. }
            | Plan::HashJoin { left, right, .. }
            | Plan::Append { left, right, .. }
            | Plan::SetOp { left, right, .. } => left.can_raise() || right.can_raise(),
            Plan::Values { rows, .. } => rows.iter().flatten().any(Expr::can_raise),
            Plan::MergeJoin(m) => m.left.can_raise() || m.right.can_raise() || m.cond.as_ref().is_some_and(Cond::can_raise),
            Plan::RangeJoin(r) => r.left.can_raise() || r.right.can_raise() || r.full.can_raise(),
            Plan::SemiJoin(s) => s.left.can_raise() || s.right.can_raise() || s.cond.as_ref().is_some_and(Cond::can_raise),
            Plan::MarkJoin(m) => m.left.can_raise() || m.right.can_raise() || m.cond.iter().chain(&m.compared).any(Cond::can_raise),
            Plan::OuterJoin { left, right, cond, .. } => {
                left.can_raise() || right.can_raise() || cond.as_ref().is_some_and(Cond::can_raise)
            }
            // Spatial adaptation is admitted only for same-SRID geometry
            // columns, of which Intersects has no other General Rule error.
            // A residual beside it may raise, judged of the pairs that
            // intersect (D15). Decode damage is still a storage failure, as
            // for an ordinary scan (D85).
            Plan::IndexJoin { spatial, outer, left, cond, .. } => {
                let proved = spatial.is_some() && matches!(outer, super::Preserved::Inner);
                let raises = |c: &Cond| if proved { residual_raises(c) } else { c.can_raise() };
                left.can_raise() || cond.as_deref().is_some_and(raises)
            }
            Plan::Distinct { input, .. } | Plan::Sort { input, .. } => input.can_raise(),
            Plan::MergeAppend { inputs, .. } => inputs.iter().any(Plan::can_raise),
            // A GRAPH_TABLE's search can always pass its limits.
            Plan::Unnest(u) => {
                let own = u.graph.is_some() || u.collections.iter().any(Expr::can_raise);
                own || u.outer.as_ref().is_some_and(Cond::can_raise) || u.input.can_raise()
            }
            Plan::Window { window, .. } => window.can_raise() || window.input.can_raise(),
            // Its search can always pass the matcher's limits.
            Plan::Recognize { recognize, .. } => recognize.can_raise(),
        }
    }
}

/// \[DESIGN\] (RULES.md D552) Whether the set function call `a` can raise
/// an error as it runs. It can if its argument or filter can, an inverse
/// distribution function's fraction can, or the function itself can.
/// COUNT, MIN and MAX cannot. A count past BIGINT would take more rows than
/// any statement reads, and MIN and MAX only compare their values. SUM and AVG can
/// overflow, and a function the core does not know may raise anything.
fn raises(a: &AggCall) -> bool {
    let own = match a.func.0.columnar().map(|c| c.0) {
        Some(ColumnarKind::Count) | Some(ColumnarKind::Min) | Some(ColumnarKind::Max) => false,
        Some(ColumnarKind::Sum) | Some(ColumnarKind::Avg) | None => true,
    };
    let parts = a.arg.as_ref().is_some_and(Expr::can_raise) || a.filter.as_ref().is_some_and(Cond::can_raise);
    own || parts || a.distribution.is_some()
}

/// Whether a conjunct of `cond` other than a spatial one, which a proved
/// spatial join raises nothing of, can raise an error.
fn residual_raises(cond: &Cond) -> bool {
    let mut conjuncts = Vec::new();
    split_and(cond.clone(), &mut conjuncts);
    conjuncts.iter().any(|c| super::spatial::recognized(c).is_none() && c.can_raise())
}
