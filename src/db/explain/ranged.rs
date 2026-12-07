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

/// The line naming `plan`'s own read, if it is one that may reach other
/// ranges.
fn reach_of(st: &State, plan: &Plan) -> Option<String> {
    if let Plan::SeqScan { table, .. } = plan {
        return table_reaches(st, table).then(|| format!("{table} (scan, pieces sent)"));
    }
    if let Plan::IndexScan { table, index, probe, slots, .. } = plan {
        if slots.is_empty() {
            return probe_reaches(st, (table, index), probe).then(|| format!("{table} (index scan, pieces sent)"));
        }
        return table_reaches(st, table).then(|| format!("{table} (index scan, pieces sent where its keys reach)"));
    }
    if let Plan::IndexJoin { table, .. } = plan {
        return table_reaches(st, table).then(|| format!("{table} (index join, keys sent a batch a range)"));
    }
    None
}

/// Adds to `found` each read of `plan` and its inputs that may reach
/// other ranges.
fn reached(st: &State, plan: &mut Plan, found: &mut Vec<String>) {
    if let Some(read) = reach_of(st, plan) {
        found.push(read);
    }
    plan.each_input(&mut |input| reached(st, input, found));
}
