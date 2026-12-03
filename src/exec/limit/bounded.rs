//! \[DESIGN\] The input of OFFSET and FETCH FIRST told how many of its first
//! rows are asked for (`Most`). It may be a sort, which then holds those
//! alone (`exec/sort/top.rs`), or a scan in an order, which then reads no
//! more than those of a source it sorts (`TableStorage::scan_ordered`).
//! Either is told through projections that keep each row and raise no
//! exception, so no row they would compute is left out. A scan is not
//! told of WITH TIES, whose peers are of ORDER BY's keys, perhaps fewer
//! than the scan's. A grouping right under them, with no sort between, is
//! asked for that many of its groups, any of them, if it may make no more
//! (`batch/first.rs`, RULES.md D1215).

use crate::db::State;
use crate::exec::batch::fewer_groups;
use crate::logical::{Expr, Most};
use crate::physical::Plan;

/// `plan`, its first `most` rows alone asked for, told so where it can be.
pub(super) fn bounded(plan: Plan, most: Most, db: &State) -> Plan {
    match plan {
        // [ISO/IEC 9075-2:2023 §7.17 GR5a] Any of its groups (RULES.md
        // D1215), and none of WITH TIES, whose peers are of an order.
        grouping @ Plan::Aggregate { .. } => asked(grouping, most, db),
        Plan::Sort { keys, detail, input, watch, .. } => Plan::Sort { keys, detail, input, most: Some(most), watch },
        Plan::SeqScan { table, columns, rows, cost, order, backward, most: before, located, watch } => {
            let most = if order.is_empty() || most.ties { before } else { Some(most.rows) };
            Plan::SeqScan { table, columns, rows, cost, order, backward, most, located, watch }
        }
        // Each partition gives no more rows than the merge may.
        Plan::MergeAppend { inputs, keys, detail } => {
            Plan::MergeAppend { inputs: inputs.into_iter().map(|p| bounded(p, most, db)).collect(), keys, detail }
        }
        Plan::Parallel(mut p) => {
            p.input = bounded(p.input, most, db);
            Plan::Parallel(p)
        }
        // [EXTENSION] A counted operator is told as its input is (RULES.md D378).
        Plan::Counted(mut c) => {
            c.input = bounded(c.input, most, db);
            Plan::Counted(c)
        }
        Plan::Project { exprs, detail, input } => {
            let input = if exprs.iter().any(Expr::can_raise) { input } else { Box::new(bounded(*input, most, db)) };
            Plan::Project { exprs, detail, input }
        }
        plan @ (Plan::IndexScan { .. }
        | Plan::Nearest(_)
        | Plan::Filter { .. }
        | Plan::Product { .. }
        | Plan::HashJoin { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::SemiJoin(_)
        | Plan::MarkJoin(_)
        | Plan::OuterJoin { .. }
        | Plan::Distinct { .. }
        | Plan::SetOp { .. }
        | Plan::System { .. }
        | Plan::Values { .. }
        | Plan::Append { .. }
        | Plan::Limit { .. }
        | Plan::Recursive { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_)
        | Plan::Unnest(_)
        | Plan::Window { .. }
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::Transfer(_)) => plan,
    }
}

/// The grouping `grouping` asked for the first `most` of its groups, any
/// of them, if it may make no more (`batch/first.rs`) and no peers are
/// asked, which are of an order.
fn asked(grouping: Plan, most: Most, db: &State) -> Plan {
    if most.ties || !fewer_groups(&grouping, db) {
        return grouping;
    }
    let Plan::Aggregate { groups, collations, aggs, seeds, detail, input, est, streamed, .. } = grouping else { return grouping };
    Plan::Aggregate { groups, collations, aggs, seeds, detail, input, est, streamed, first: Some(most.rows) }
}
