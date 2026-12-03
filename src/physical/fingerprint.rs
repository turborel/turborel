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

use crate::catalog::QualifiedName;
use crate::hash::xxhash::Xxh3;

use super::Plan;

/// What ends each part of the canonical form, a byte no name holds.
const END: u8 = 0;

/// \[EXTENSION\] The identifier of `plan`, as the module says. The form is
/// streamed into the hash as it is walked, a table's and an index's names
/// as their bytes and any other name by its own `Display`, straight into
/// the state, so no part of it is built or allocated. A statement whose
/// plan is not kept hashes it at each run, in the one walk that gives its
/// nodes their counts (`exec/progress.rs`), so this is on the path of
/// every such statement.
pub fn plan_id(plan: &Plan) -> u64 {
    let mut form = Form::new();
    let mut stack = vec![(plan, ())];
    while let Some((node, ())) = stack.pop() {
        let inputs = pushed(node, &mut stack, ());
        form.node(node, inputs);
    }
    form.digest()
}

/// The canonical form of a plan, as it is hashed.
pub(crate) struct Form<'a>(Xxh3<'a>);

impl fmt::Write for Form<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

impl Form<'_> {
    /// The form of no node yet.
    pub(crate) fn new() -> Self {
        Form(Xxh3::new())
    }

    /// Adds `node`, of `inputs` inputs, the next node in preorder.
    pub(crate) fn node(&mut self, node: &Plan, inputs: usize) {
        described(node, self);
        self.0.update(&u64::try_from(inputs).unwrap_or(u64::MAX).to_le_bytes());
    }

    /// The identifier of the nodes added.
    pub(crate) fn digest(&self) -> u64 {
        self.0.digest64()
    }

    /// Adds `name` and each of `objects`, each ended by `END`.
    fn parts(&mut self, name: &str, objects: &[&dyn Display]) {
        self.text(name);
        for object in objects {
            // Writing into the hash cannot fail.
            let _ = write!(self, "{object}");
            self.0.update(&[END]);
        }
    }

    /// Adds the operator `name` of a read of `table`, by `index` if one,
    /// each ended by `END`. The table's bytes are those its `Display`
    /// writes, put straight into the state, so a scan's form is no
    /// formatting.
    fn read(&mut self, name: &str, table: &QualifiedName, index: Option<&str>) {
        self.text(name);
        self.table(table);
        if let Some(index) = index {
            self.text(index);
        }
    }

    /// Adds `text` ended by `END`.
    fn text(&mut self, text: &str) {
        self.0.update(text.as_bytes());
        self.0.update(&[END]);
    }

    /// Adds `table` as its `Display` writes it, ended by `END`.
    fn table(&mut self, table: &QualifiedName) {
        let (first, last) = if table.ident.is_empty() { ("schema ", &table.auth) } else { (".", &table.ident) };
        if !table.ident.is_empty() {
            self.0.update(table.auth.as_bytes());
        }
        self.0.update(first.as_bytes());
        self.text(last);
    }
}

/// Adds to `form` the name of `node`'s operator, and the table and index
/// it reads, if any.
fn described(node: &Plan, form: &mut Form<'_>) {
    match node {
        Plan::SeqScan { table, .. } => form.read("SeqScan", table, None),
        Plan::IndexScan { table, index, covering, .. } => {
            form.read(if *covering { "IndexOnlyScan" } else { "IndexScan" }, table, Some(index));
        }
        Plan::IndexJoin { table, index, .. } => form.read("IndexJoin", table, Some(index)),
        Plan::Nearest(read) => form.read("Nearest", &read.table, Some(&read.index)),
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

/// Pushes on `stack` each input of `node`, each with `with`, in the
/// reverse of the order EXPLAIN shows them, so they are popped in it, and
/// how many it pushed. Nothing is allocated but the stack's own growth.
pub(crate) fn pushed<'a, T: Copy>(node: &'a Plan, stack: &mut Vec<(&'a Plan, T)>, with: T) -> usize {
    let at = stack.len();
    {
        let mut push = |input: &'a Plan| stack.push((input, with));
        match node {
            Plan::SeqScan { .. }
            | Plan::Nearest(_)
            | Plan::IndexScan { .. }
            | Plan::Values { .. }
            | Plan::System { .. }
            | Plan::WorkTable { .. }
            | Plan::Transition { .. } => {}
            Plan::Shared(s) => push(&s.input),
            Plan::Counted(c) => push(&c.input),
            Plan::Recursive { fixpoint, .. } => {
                let (first, second, rest) = fixpoint.plans();
                first.into_iter().chain(second).chain(rest).for_each(push);
            }
            Plan::Product { left, right, .. }
            | Plan::HashJoin { left, right, .. }
            | Plan::OuterJoin { left, right, .. }
            | Plan::Append { left, right, .. }
            | Plan::SetOp { left, right, .. } => [&**left, &**right].into_iter().for_each(push),
            Plan::Parallel(p) => push(&p.input),
            Plan::Transfer(t) => t.input().into_iter().for_each(push),
            Plan::Filter { input, .. }
            | Plan::Aggregate { input, .. }
            | Plan::Project { input, .. }
            | Plan::Distinct { input, .. }
            | Plan::Sort { input, .. }
            | Plan::Limit { input, .. }
            | Plan::IndexJoin { left: input, .. } => push(input),
            Plan::Unnest(u) => push(&u.input),
            Plan::Window { window, .. } => push(&window.input),
            Plan::Recognize { recognize, .. } => push(&recognize.input),
            Plan::Polymorphic(p) => p.inputs.iter().for_each(push),
            Plan::MergeAppend { inputs, .. } => inputs.iter().for_each(push),
            Plan::MergeJoin(m) => [&m.left, &m.right].into_iter().for_each(push),
            Plan::RangeJoin(r) => [&r.left, &r.right].into_iter().for_each(push),
            Plan::SemiJoin(s) => [&s.left, &s.right].into_iter().for_each(push),
            Plan::MarkJoin(m) => [&m.left, &m.right].into_iter().for_each(push),
        }
    }
    if let Some(inputs) = stack.get_mut(at..) {
        inputs.reverse();
    }
    stack.len().saturating_sub(at)
}

// Unit tests that the streamed form hashes as the form built whole did
// (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
