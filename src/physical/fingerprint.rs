//! \[EXTENSION\] A plan's identifier (RULES.md D2545). It is the XXH3-64 of
//! the plan's shape, written in a canonical form, so the same plan has the
//! same identifier from one run to the next, and on every server of one
//! version. The form is the plan's operators in preorder, each by its name,
//! the table and index it reads if any, and how many inputs it has. That is
//! what a plan is as an operator sees it: which operators over which
//! tables, read by which indexes. It leaves out what changes from one run
//! of the same plan to the next, its constants, its estimates and costs,
//! and the degree a parallel part runs at, which follows the workers free.
//!
//! The walk keeps its own stack rather than recurring, so a plan of any
//! depth is walked in bounded stack (RULES.md R-CF-6).

use crate::hash::xxhash::xxh3_64;

use super::Plan;

/// What ends each part of the canonical form, a byte no name holds.
const END: u8 = 0;

/// \[EXTENSION\] The identifier of `plan`, as the module says.
pub fn plan_id(plan: &Plan) -> u64 {
    let mut form: Vec<u8> = Vec::new();
    let mut stack = vec![plan];
    while let Some(node) = stack.pop() {
        let (name, objects) = described(node);
        let inputs = inputs(node);
        form.extend_from_slice(name.as_bytes());
        form.push(END);
        for object in objects {
            form.extend_from_slice(object.as_bytes());
            form.push(END);
        }
        form.extend_from_slice(&u64::try_from(inputs.len()).unwrap_or(u64::MAX).to_le_bytes());
        stack.extend(inputs.into_iter().rev());
    }
    xxh3_64(&form)
}

/// The name of `node`'s operator, and the table and index it reads, if any.
fn described(node: &Plan) -> (&'static str, Vec<String>) {
    match node {
        Plan::SeqScan { table, .. } => ("SeqScan", vec![table.to_string()]),
        Plan::IndexScan { table, index, covering, .. } => {
            (if *covering { "IndexOnlyScan" } else { "IndexScan" }, vec![table.to_string(), index.clone()])
        }
        Plan::IndexJoin { table, index, .. } => ("IndexJoin", vec![table.to_string(), index.to_string()]),
        Plan::Nearest(read) => ("Nearest", vec![read.table.to_string(), read.index.clone()]),
        Plan::System { read } => ("System", vec![read.name().to_string()]),
        Plan::Filter { .. } => ("Filter", Vec::new()),
        Plan::Product { .. } => ("Product", Vec::new()),
        Plan::HashJoin { .. } => ("HashJoin", Vec::new()),
        Plan::OuterJoin { .. } => ("OuterJoin", Vec::new()),
        Plan::MergeJoin(_) => ("MergeJoin", Vec::new()),
        Plan::RangeJoin(_) => ("RangeJoin", Vec::new()),
        Plan::SemiJoin(s) => (s.operator(), Vec::new()),
        Plan::MarkJoin(m) => (m.operator(), Vec::new()),
        Plan::Aggregate { streamed, .. } => (if *streamed { "AggregateStreamed" } else { "Aggregate" }, Vec::new()),
        Plan::Project { .. } => ("Project", Vec::new()),
        Plan::Distinct { streamed, .. } => (if *streamed { "DistinctStreamed" } else { "Distinct" }, Vec::new()),
        Plan::SetOp { .. } => ("SetOp", Vec::new()),
        Plan::Values { .. } => ("Values", Vec::new()),
        Plan::Append { .. } => ("Append", Vec::new()),
        Plan::MergeAppend { .. } => ("MergeAppend", Vec::new()),
        Plan::Sort { .. } => ("Sort", Vec::new()),
        Plan::Limit { .. } => ("Limit", Vec::new()),
        Plan::Recursive { .. } => ("Recursive", Vec::new()),
        Plan::WorkTable { .. } => ("WorkTable", Vec::new()),
        Plan::Transition { .. } => ("Transition", Vec::new()),
        Plan::Unnest(_) => ("Unnest", Vec::new()),
        Plan::Window { .. } => ("Window", Vec::new()),
        Plan::Recognize { .. } => ("Recognize", Vec::new()),
        Plan::Polymorphic(p) => ("Polymorphic", vec![p.function()]),
        Plan::Parallel(_) => ("Parallel", Vec::new()),
        Plan::Counted(_) => ("Counted", Vec::new()),
        Plan::Transfer(_) => ("Transfer", Vec::new()),
        Plan::Shared(_) => ("Shared", Vec::new()),
    }
}

/// The inputs of `node`, in the order EXPLAIN shows them.
pub(crate) fn inputs(node: &Plan) -> Vec<&Plan> {
    match node {
        Plan::SeqScan { .. }
        | Plan::Nearest(_)
        | Plan::IndexScan { .. }
        | Plan::Values { .. }
        | Plan::System { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. } => Vec::new(),
        Plan::Shared(s) => vec![&s.input],
        Plan::Counted(c) => vec![&c.input],
        Plan::Recursive { fixpoint, .. } => {
            let (first, second, rest) = fixpoint.plans();
            first.into_iter().chain(second).chain(rest).collect()
        }
        Plan::Product { left, right, .. }
        | Plan::HashJoin { left, right, .. }
        | Plan::OuterJoin { left, right, .. }
        | Plan::Append { left, right, .. }
        | Plan::SetOp { left, right, .. } => vec![left, right],
        Plan::Parallel(p) => vec![&p.input],
        Plan::Transfer(t) => t.input().into_iter().collect(),
        Plan::Filter { input, .. }
        | Plan::Aggregate { input, .. }
        | Plan::Project { input, .. }
        | Plan::Distinct { input, .. }
        | Plan::Sort { input, .. }
        | Plan::Limit { input, .. }
        | Plan::IndexJoin { left: input, .. } => vec![input],
        Plan::Unnest(u) => vec![&u.input],
        Plan::Window { window, .. } => vec![&window.input],
        Plan::Recognize { recognize, .. } => vec![&recognize.input],
        Plan::Polymorphic(p) => p.inputs.iter().collect(),
        Plan::MergeAppend { inputs, .. } => inputs.iter().collect(),
        Plan::MergeJoin(m) => vec![&m.left, &m.right],
        Plan::RangeJoin(r) => vec![&r.left, &r.right],
        Plan::SemiJoin(s) => vec![&s.left, &s.right],
        Plan::MarkJoin(m) => vec![&m.left, &m.right],
    }
}
