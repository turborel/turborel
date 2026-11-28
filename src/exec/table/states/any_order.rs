//! \[DESIGN\] (RULES.md D1326) Set functions whose states merged in any
//! order are those merged in the order of their rows. A count adds
//! whole numbers, and an exact total or extreme adds or compares exact
//! numbers, so neither depends on the order its parts are merged in. An
//! approximate sum rounds as it adds, and an extreme of texts keeps the
//! first of values equal as they compare, so both depend on it, and so
//! does any function kept as an accumulator, whose merge is its own.
//!
//! A set function of the second grouping of a pair that merges a part of
//! the first's (D1280) keeps that part's states, so it is the part's
//! function that is judged. One kept in a pair's side (D1324) is taken
//! once, after the sub-parts' tables are merged, so it is not judged.

use std::slice;

use super::parts;
use super::{Carried, Typed};
use crate::exec::batch::Taken;
use crate::exec::table::GroupTable;
use crate::functions::MERGED;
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

    /// Whether the states of every one of `aggs`, a pair's second
    /// grouping's, each taken as `taken` says, merged in any order are
    /// those merged in their rows' order: of one kept in the side `sided`
    /// names, so; of one that merges a part of `firsts`, the first's set
    /// functions beside its `width` keys, as that part's are; of any other,
    /// as its own are (`merged_in_any_order`).
    pub(in crate::exec) fn seconds_merged_in_any_order(
        (aggs, taken): (&[AggCall], &[Taken]),
        (firsts, width): (&[AggCall], usize),
        sided: &[Option<usize>],
    ) -> bool {
        aggs.iter().zip(taken).enumerate().all(|(i, (agg, take))| {
            if sided.get(i).is_some_and(Option::is_some) {
                return true;
            }
            let part = if let Taken::Column(at) = take { at.checked_sub(width).and_then(|at| firsts.get(at)) } else { None };
            let merges = agg.func.0.name() == MERGED && agg.filter.is_none();
            let judged = part.filter(|_| merges).unwrap_or(agg);
            GroupTable::merged_in_any_order(slice::from_ref(judged))
        })
    }
}
