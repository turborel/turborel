//! \[EXTENSION\] (RULES.md D3774) What EXPLAIN tells of a plan's reads of
//! tables spanning ranges: each read that may reach other ranges, by its
//! table, and how it reaches them. A scan sends its pieces to the ranges
//! its keys reach; an index join sends the keys of each batch of its outer
//! rows to the ranges holding them, one message a range. A read of keys
//! the node's own range holds sends nothing and is not named.

use crate::db::State;
use crate::exec::reach::{probe_reaches, table_reaches};
use crate::physical::Plan;

/// `text`, a plan, with a line naming the reads of `physical` that may
/// reach other ranges, if any does.
pub(super) fn with_ranges(st: &State, physical: &Plan, text: String) -> String {
    if !st.jobs.ranging().spans() {
        return text;
    }
    let mut found = Vec::new();
    reached(st, &mut physical.clone(), &mut found);
    if found.is_empty() {
        return text;
    }
    format!("{text}-- reaches other ranges: {}\n", found.join(", "))
}

/// Adds to `found` each read of `plan` and its inputs that may reach
/// other ranges.
fn reached(st: &State, plan: &mut Plan, found: &mut Vec<String>) {
    match &*plan {
        Plan::SeqScan { table, .. } if table_reaches(st, table) => found.push(format!("{table} (scan, pieces sent)")),
        Plan::IndexScan { table, index, probe, slots, .. } if slots.is_empty() && probe_reaches(st, (table, index), probe) => {
            found.push(format!("{table} (index scan, pieces sent)"));
        }
        Plan::IndexScan { table, slots, .. } if !slots.is_empty() && table_reaches(st, table) => {
            found.push(format!("{table} (index scan, pieces sent where its keys reach)"));
        }
        Plan::IndexJoin { table, .. } if table_reaches(st, table) => found.push(format!("{table} (index join, keys sent a batch a range)")),
        _ => {}
    }
    plan.each_input(&mut |input| reached(st, input, found));
}
