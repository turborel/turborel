//! \[DESIGN\] (RULES.md D1570) What a part's line says of how its indexes
//! are cut into morsels. Each index scan or nearest read of the part names
//! its index and the order its method cuts it in, as `index::scan_cut_order`
//! says of the scan's probe and a nearest read's `cut` of the read, so
//! EXPLAIN shows the cut a member of the replica group cuts its own copy at
//! too (RULES.md D1508). A part with a lateral step is cut by its input's
//! rows (RULES.md D1605).

use super::super::Plan;

/// The words a part's line shows of the indexes its part `input` reads
/// and how each is cut, each `, cut by <order>s of <index>`, the order
/// made plural, then ` in rounds` of a nearest read searched in rounds
/// (RULES.md D1580), none of an index its method does not cut.
pub(super) fn cut_words(input: &Plan) -> String {
    let mut read = Vec::new();
    reads(input, &mut read);
    let rounds = |rounded: bool| if rounded { " in rounds" } else { "" };
    read.into_iter()
        .filter_map(|(index, order, rounded)| {
            // [DESIGN] (RULES.md D1605) A lateral step's part is cut by
            // the rows of its input, its query run whole for each.
            if index.is_empty() {
                return Some(format!("{OUTER_ROWS}{}", order.unwrap_or_default()));
            }
            order.map(|order| format!(", cut by {} of {index}{}", plural(order), rounds(rounded)))
        })
        .collect()
}

/// What a part's line says of a part with a lateral step.
const OUTER_ROWS: &str = ", cut by outer rows";

/// What it adds of a lateral step whose query places a slot in an index's
/// probe or a nearest read's measure. A row whose value there is null runs
/// the query as the plan alone runs it, on the statement's own node.
const NULL_KEYS: &str = ", rows of null keys run here";

/// The plural of `order`, a noun and the words after it, "hashes" of
/// "hash", "rows after the whole walk" of "row after the whole walk".
fn plural(order: &str) -> String {
    let (noun, after) = order.split_once(' ').map_or((order, None), |(noun, after)| (noun, Some(after)));
    let ending = if noun.ends_with('h') || noun.ends_with('s') { "es" } else { "s" };
    after.map_or_else(|| format!("{noun}{ending}"), |after| format!("{noun}{ending} {after}"))
}

/// Adds to `out` the index of each index scan and nearest read of `plan`,
/// a part, in the order EXPLAIN writes them, the order its method cuts it
/// in if it cuts its probe (`index::scan_cut_order`, `NearestRead::cut`),
/// and whether it is searched in rounds (`NearestRead::in_rounds`).
fn reads<'a>(plan: &'a Plan, out: &mut Vec<(&'a str, Option<&'static str>, bool)>) {
    match plan {
        Plan::IndexScan { index, method, probe, .. } => out.push((index, crate::index::scan_cut_order(method, probe), false)),
        Plan::Nearest(read) => out.push((&read.index, read.cut, read.in_rounds())),
        Plan::Filter { input, .. }
        | Plan::Project { input, .. }
        | Plan::Aggregate { input, .. }
        | Plan::Distinct { input, .. }
        | Plan::Sort { input, .. } => reads(input, out),
        Plan::Counted(c) => reads(&c.input, out),
        Plan::Unnest(u) => {
            if let Some(lateral) = &u.lateral {
                out.push(("", Some(if lateral.keyed { NULL_KEYS } else { "" }), false));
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

// Unit tests of the cuts a part's line names (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::QualifiedName;
    use crate::index::Probe;
    use crate::index::cut_check::any_call;
    use crate::index::xml::{PathPattern, Target, XmlLookup, XmlProbe};

    /// A scan of index IX of `method` by `probe`.
    fn scan(method: &str, probe: Probe) -> Plan {
        Plan::IndexScan {
            watch: crate::physical::Watch::default(),
            table: QualifiedName { auth: "A".into(), ident: "T".into() },
            index: "IX".into(),
            method: method.into(),
            probe,
            slots: Vec::new(),
            runs: Vec::new(),
            reverse: false,
            columns: vec![0],
            detail: String::new(),
            est: 1.0_f64,
            cost: 1.0_f64,
            covering: false,
            located: false,
            decided: None,
        }
    }

    /// A probe of one lookup of every element, compared with no value.
    fn bare_lookup() -> Probe {
        let lookup = XmlLookup { pattern: PathPattern { steps: Vec::new(), target: Target::Element }, comparisons: Vec::new(), row: None };
        Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered: false, lookups: vec![lookup], any: false }))
    }

    /// Verifies: [DESIGN] RULES.md D1570. A part's line names the cut of a
    /// scan whose method cuts its probe, and none of a scan whose method
    /// never cuts it, a B-link's call, `xml_value`'s lookup of no value, or
    /// any probe of a plug-in's method. It was named by the method alone,
    /// though the read was not cut (R-TEST-7).
    #[test]
    fn a_part_names_the_cut_of_a_probe_its_method_cuts_alone() {
        assert_eq!(cut_words(&scan(crate::index::BTREE_METHOD, Probe::All)), ", cut by keys of IX");
        assert_eq!(cut_words(&scan(crate::index::BTREE_METHOD, any_call())), "");
        assert_eq!(cut_words(&scan(crate::index::XML_PATH_METHOD, bare_lookup())), ", cut by rows of IX");
        assert_eq!(cut_words(&scan(crate::index::XML_VALUE_METHOD, bare_lookup())), "");
        assert_eq!(cut_words(&scan("a_plugin", Probe::All)), "");
    }
}
