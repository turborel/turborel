//! \[DESIGN\] (RULES.md D1570) What a part's line says of how its indexes
//! are cut into morsels. Each index scan or nearest read of the part names
//! its index and the order its method cuts it in, as `index::cut_order`
//! and a nearest read's `cut` say, so EXPLAIN shows the cut a member of the replica group cuts its
//! own copy at too (RULES.md D1508). A part with a lateral step is cut by
//! its input's rows (RULES.md D1605).

use super::super::Plan;

/// The words a part's line shows of the indexes its part `input` reads
/// and how each is cut, each `, cut by <order>s of <index>`, the order
/// made plural, none of an index its method does not cut.
pub(super) fn cut_words(input: &Plan) -> String {
    let mut read = Vec::new();
    reads(input, &mut read);
    read.into_iter()
        .filter_map(|(index, order)| {
            // [DESIGN] (RULES.md D1605) A lateral step's part is cut by
            // the rows of its input, its query run whole for each.
            if index.is_empty() {
                return Some(format!("{OUTER_ROWS}{}", order.unwrap_or_default()));
            }
            order.map(|order| format!(", cut by {} of {index}", plural(order)))
        })
        .collect()
}

/// What a part's line says of a part with a lateral step.
const OUTER_ROWS: &str = ", cut by outer rows";

/// What it adds of a lateral step whose query places a slot in an index's
/// probe or a nearest read's measure. A row whose value there is null runs
/// the query as the plan alone runs it, on the statement's own node.
const NULL_KEYS: &str = ", rows of null keys run here";

/// The plural of `order`, a noun of one word, "hashes" of "hash".
fn plural(order: &str) -> String {
    let ending = if order.ends_with('h') || order.ends_with('s') { "es" } else { "s" };
    format!("{order}{ending}")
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
        Plan::Unnest(u) => {
            if let Some(lateral) = &u.lateral {
                out.push(("", Some(if lateral.keyed { NULL_KEYS } else { "" })));
            }
            reads(&u.input, out);
        }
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
