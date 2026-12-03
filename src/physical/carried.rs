//! \[DESIGN\] The rows a physical plan carries as estimated (RULES.md
//! D370). An operator gives its own estimate where it holds one, and a
//! projection and a sort give their input's. So a plan's rows can be read
//! at any node, as the executor's hash tables are sized by and an EXPLAIN
//! may show.

use super::{Plan, Preserved};
use crate::storage::cost_of;

impl Plan {
    /// Its estimated rows, if the planner estimated them.
    pub fn est(&self) -> Option<f64> {
        match self {
            Plan::SeqScan { rows, .. } => Some(cost_of(*rows)),
            Plan::IndexScan { est, .. }
            | Plan::Filter { est, .. }
            | Plan::Product { est, .. }
            | Plan::HashJoin { est, .. }
            | Plan::OuterJoin { est, .. }
            | Plan::Aggregate { est, .. }
            | Plan::Distinct { est, .. }
            | Plan::SetOp { est, .. }
            | Plan::Append { est, .. }
            | Plan::Limit { est, .. }
            | Plan::Window { est, .. } => Some(*est),
            Plan::MergeJoin(m) => Some(m.est),
            Plan::RangeJoin(r) => Some(r.est),
            Plan::SemiJoin(s) => Some(s.est),
            Plan::MarkJoin(m) => Some(m.est),
            Plan::Project { input, .. } | Plan::Sort { input, .. } => input.est(),
            Plan::Parallel(p) => p.input.est(),
            Plan::Counted(c) => c.input.est(),
            Plan::Shared(s) => s.input.est(),
            Plan::Transfer(t) => t.input().and_then(Plan::est),
            Plan::IndexJoin { left, est, outer, .. } => {
                let left = left.est()?;
                let found = left * est;
                // A semi join gives at most each left row, an antijoin the
                // rest.
                Some(match outer {
                    Preserved::Inner => found,
                    Preserved::Outer | Preserved::Both(_) => found.max(left),
                    Preserved::Semi => found.min(left),
                    Preserved::Anti => (left - found.min(left)).max(left.min(1.0_f64)),
                })
            }
            Plan::MergeAppend { inputs, .. } => inputs.iter().map(Plan::est).sum(),
            // [DESIGN] (RULES.md D1605) A lateral step gives its query's
            // rows of each row of its input.
            Plan::Unnest(u) => Some(u.input.est()? * u.lateral.as_ref()?.rows),
            Plan::Values { rows, .. } => Some(cost_of(rows.len())),
            Plan::Nearest(_)
            | Plan::System { .. }
            | Plan::Recursive { .. }
            | Plan::WorkTable { .. }
            | Plan::Transition { .. }
            | Plan::Recognize { .. }
            | Plan::Polymorphic(_) => None,
        }
    }

    /// The sum of the estimates of `left` and `right`, as an append of
    /// them gives, of those known.
    pub(super) fn summed(left: &Plan, right: &Plan) -> f64 {
        left.est().unwrap_or(0.0_f64) + right.est().unwrap_or(0.0_f64)
    }
}
