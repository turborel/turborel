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

use std::fmt::{self, Display, Write as _};

use crate::hash::xxhash::Xxh3;

use super::Plan;

/// What ends each part of the canonical form, a byte no name holds.
const END: u8 = 0;

/// \[EXTENSION\] The identifier of `plan`, as the module says. The form is
/// streamed into the hash as it is walked, each name written by its own
/// `Display` straight into the state, so no part of it is built or
/// allocated. A statement whose plan is not kept hashes it at each run,
/// so this is on the path of every such statement.
pub fn plan_id(plan: &Plan) -> u64 {
    let mut form = Form(Xxh3::new());
    let mut stack = vec![plan];
    while let Some(node) = stack.pop() {
        let inputs = inputs(node);
        described(node, &mut form);
        form.0.update(&u64::try_from(inputs.len()).unwrap_or(u64::MAX).to_le_bytes());
        stack.extend(inputs.into_iter().rev());
    }
    form.0.digest64()
}

/// The canonical form of a plan, as it is hashed.
struct Form<'a>(Xxh3<'a>);

impl fmt::Write for Form<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

impl Form<'_> {
    /// Adds `name` and each of `objects`, each ended by `END`.
    fn parts(&mut self, name: &str, objects: &[&dyn Display]) {
        self.0.update(name.as_bytes());
        self.0.update(&[END]);
        for object in objects {
            // Writing into the hash cannot fail.
            let _ = write!(self, "{object}");
            self.0.update(&[END]);
        }
    }
}

/// Adds to `form` the name of `node`'s operator, and the table and index
/// it reads, if any.
fn described(node: &Plan, form: &mut Form<'_>) {
    match node {
        Plan::SeqScan { table, .. } => form.parts("SeqScan", &[table]),
        Plan::IndexScan { table, index, covering, .. } => {
            form.parts(if *covering { "IndexOnlyScan" } else { "IndexScan" }, &[table, index]);
        }
        Plan::IndexJoin { table, index, .. } => form.parts("IndexJoin", &[table, index]),
        Plan::Nearest(read) => form.parts("Nearest", &[&read.table, &read.index]),
        Plan::System { read } => form.parts("System", &[&read.name()]),
        Plan::Polymorphic(p) => form.parts("Polymorphic", &[&p.function()]),
        Plan::Filter { .. } => form.parts("Filter", &[]),
        Plan::Product { .. } => form.parts("Product", &[]),
        Plan::HashJoin { .. } => form.parts("HashJoin", &[]),
        Plan::OuterJoin { .. } => form.parts("OuterJoin", &[]),
        Plan::MergeJoin(_) => form.parts("MergeJoin", &[]),
        Plan::RangeJoin(_) => form.parts("RangeJoin", &[]),
        Plan::SemiJoin(s) => form.parts(s.operator(), &[]),
        Plan::MarkJoin(m) => form.parts(m.operator(), &[]),
        Plan::Aggregate { streamed, .. } => form.parts(if *streamed { "AggregateStreamed" } else { "Aggregate" }, &[]),
        Plan::Project { .. } => form.parts("Project", &[]),
        Plan::Distinct { streamed, .. } => form.parts(if *streamed { "DistinctStreamed" } else { "Distinct" }, &[]),
        Plan::SetOp { .. } => form.parts("SetOp", &[]),
        Plan::Values { .. } => form.parts("Values", &[]),
        Plan::Append { .. } => form.parts("Append", &[]),
        Plan::MergeAppend { .. } => form.parts("MergeAppend", &[]),
        Plan::Sort { .. } => form.parts("Sort", &[]),
        Plan::Limit { .. } => form.parts("Limit", &[]),
        Plan::Recursive { .. } => form.parts("Recursive", &[]),
        Plan::WorkTable { .. } => form.parts("WorkTable", &[]),
        Plan::Transition { .. } => form.parts("Transition", &[]),
        Plan::Unnest(_) => form.parts("Unnest", &[]),
        Plan::Window { .. } => form.parts("Window", &[]),
        Plan::Recognize { .. } => form.parts("Recognize", &[]),
        Plan::Parallel(_) => form.parts("Parallel", &[]),
        Plan::Counted(_) => form.parts("Counted", &[]),
        Plan::Transfer(_) => form.parts("Transfer", &[]),
        Plan::Shared(_) => form.parts("Shared", &[]),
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

// Unit tests that the streamed form hashes as the form built whole did
// (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
