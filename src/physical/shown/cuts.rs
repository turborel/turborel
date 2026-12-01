//! \[DESIGN\] (RULES.md D1570) What a part's line says of how its indexes
//! are cut into morsels. Each index scan or nearest read of the part names
//! its index and the order its method cuts it in, as `index::cut_order`
//! and `index::nearest_cut_order` say, so EXPLAIN shows the cut a member of the replica group cuts its
//! own copy at too (RULES.md D1508).

use super::super::Plan;

/// The words a part's line shows of the indexes its part `input` reads
/// and how each is cut, each `, cut by <order>s of <index>`, none of an
/// index its method does not cut.
pub(super) fn cut_words(input: &Plan) -> String {
    let mut read = Vec::new();
    reads(input, &mut read);
    read.into_iter().filter_map(|(index, order)| order.map(|order| format!(", cut by {order}s of {index}"))).collect()
}

/// Adds to `out` the index of each index scan and nearest read of `plan`,
/// a part, in the order EXPLAIN writes them, and the order its method
/// cuts it in if it does (`index::cut_order`, `index::nearest_cut_order`).
fn reads<'a>(plan: &'a Plan, out: &mut Vec<(&'a str, Option<&'static str>)>) {
    match plan {
        Plan::IndexScan { index, method, .. } => out.push((index, crate::index::cut_order(method))),
        Plan::Nearest(read) => out.push((&read.index, crate::index::nearest_cut_order(&read.method))),
        Plan::Filter { input, .. }
        | Plan::Project { input, .. }
        | Plan::Aggregate { input, .. }
        | Plan::Distinct { input, .. }
        | Plan::Sort { input, .. } => reads(input, out),
        Plan::Counted(c) => reads(&c.input, out),
        Plan::Window { window, .. } => reads(&window.input, out),
        Plan::HashJoin { left, right, .. }
        | Plan::OuterJoin { left, right, .. }
        | Plan::Append { left, right, .. }
        | Plan::SetOp { left, right, .. } => {
            reads(left, out);
            reads(right, out);
        }
        Plan::SemiJoin(s) => {
            reads(&s.left, out);
            reads(&s.right, out);
        }
        Plan::SeqScan { .. }
        | Plan::Values { .. }
        | Plan::Product { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::MarkJoin(_)
        | Plan::Limit { .. }
        | Plan::Unnest(_)
        | Plan::Recognize { .. }
        | Plan::Polymorphic(_)
        | Plan::MergeAppend { .. }
        | Plan::Recursive { .. }
        | Plan::System { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_)
        | Plan::Parallel(_)
        | Plan::Transfer(_) => {}
    }
}
