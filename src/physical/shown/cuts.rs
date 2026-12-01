//! \[DESIGN\] (RULES.md D1570) What a part's line says of how its indexes
//! are cut into morsels. Each index scan or nearest read of the part names
//! its index and the order its method cuts it in, as `index::cut_order`
//! and a nearest read's `cut` say, so EXPLAIN shows the cut a member of the replica group cuts its
//! own copy at too (RULES.md D1508).

use super::super::Plan;

/// The words a part's line shows of the indexes its part `input` reads
/// and how each is cut, each `, cut by <order>s of <index>`, the order
/// made plural, none of an index its method does not cut.
pub(super) fn cut_words(input: &Plan) -> String {
    let mut read = Vec::new();
    reads(input, &mut read);
    read.into_iter().filter_map(|(index, order)| order.map(|order| format!(", cut by {} of {index}", plural(order)))).collect()
}

/// The plural of `order`, a noun and the words after it, "hashes" of
/// "hash", "rows after the whole walk" of "row after the whole walk".
fn plural(order: &str) -> String {
    let (noun, after) = order.split_once(' ').map_or((order, None), |(noun, after)| (noun, Some(after)));
    let ending = if noun.ends_with('h') || noun.ends_with('s') { "es" } else { "s" };
    after.map_or_else(|| format!("{noun}{ending}"), |after| format!("{noun}{ending} {after}"))
}

/// Adds to `out` the index of each index scan and nearest read of `plan`,
/// a part, in the order EXPLAIN writes them, and the order its method
/// cuts it in if it does (`index::cut_order`, `NearestRead::cut`).
fn reads<'a>(plan: &'a Plan, out: &mut Vec<(&'a str, Option<&'static str>)>) {
    match plan {
        Plan::IndexScan { index, method, .. } => out.push((index, crate::index::cut_order(method))),
        Plan::Nearest(read) => out.push((&read.index, read.cut)),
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
