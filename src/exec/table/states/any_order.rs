//! \[DESIGN\] (RULES.md D1326) Set functions whose states merged in any
//! order are those merged in the order of their rows. A count adds
//! whole numbers, and an exact total or extreme adds or compares exact
//! numbers, so neither depends on the order its parts are merged in. An
//! approximate sum rounds as it adds, and an extreme of texts keeps the
//! first of values equal as they compare, so both depend on it, and so
//! does any function kept as an accumulator, whose merge is its own.

use super::parts;
use super::{Carried, Typed};
use crate::exec::table::GroupTable;
use crate::logical::AggCall;

impl GroupTable {
    /// Whether the states of every one of `aggs` merged in any order are
    /// those merged in their rows' order: each a count, or an exact
    /// total or extreme kept in a column, its own or a part's.
    pub(in crate::exec) fn merged_in_any_order(aggs: &[AggCall]) -> bool {
        aggs.iter().all(|agg| {
            let kind = agg.func.0.columnar().map(|c| c.0);
            let column = parts::column_of(agg).or_else(|| Typed::of(kind, &agg.result));
            !agg.distinct && Carried::of(agg).is_none() && matches!(column, Some(Typed::Count(_) | Typed::Exact(_)))
        })
    }
}
