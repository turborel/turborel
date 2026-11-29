//! \[DESIGN\] (RULES.md D665) A chain of predicate transfer. Its links are
//! inner hash joins, LEFT outer joins of no condition of an operand's own,
//! and filters and projections over them. Below them are its leaves, each
//! any other plan, a filter over a scan among them. The planner and the
//! executor walk a chain alike, past the operators EXPLAIN ANALYZE counts.
//! So a leaf has the same number in both, its place in a walk of the
//! chain's left inputs before its right ones.
//!
//! A key of a LEFT join transfers only from its left operand to its right.
//! A right row no left row matches is in no row of the join, but a left
//! row no right row matches is, with nulls [ISO/IEC 9075:1992 §7.5 GR4]. A
//! key of a join above it of a column of its right operand transfers both
//! ways, as a row the LEFT join made with nulls matches none of it. A key
//! on which nulls match is the exception, as such a row would match it.

use std::collections::HashMap;

use super::Step;
use crate::db::State;
use crate::logical::{Expr, OuterJoin};
use crate::physical::{JoinKey, Plan};

/// \[DESIGN\] The deepest a chain is walked, past which it is no chain. It
/// is more links than a chain the enumeration plans has (RULES.md R-CF-6).
pub(crate) const LINKS: usize = 512;

/// A key of a chain as a step from its join's left leaf to its right's,
/// and whether it transfers back too.
#[derive(Debug, Clone, Copy)]
pub(super) struct Key {
    pub(super) step: Step,
    pub(super) both: bool,
}

/// Of a join link, its operands, its keys, the width of its left
/// operand's rows if it holds it, and whether it is a LEFT join.
type Joined<'p> = (&'p Plan, &'p Plan, &'p [JoinKey], Option<usize>, bool);

/// `plan`'s join, past a counted operator, if it is a link's.
fn joined(plan: &Plan) -> Option<Joined<'_>> {
    if let Plan::HashJoin { left, right, keys, .. } = plan.bare() {
        return Some((left, right, keys, None, false));
    }
    let Plan::OuterJoin { kind: OuterJoin::Left, own: None, left, right, keys, widths, .. } = plan.bare() else { return None };
    Some((left, right, keys, Some(widths.0), true))
}

/// Whether `plan` is a link of a chain. That is a join `joined` takes, or
/// a filter or a projection over a link.
pub(crate) fn link(plan: &Plan) -> bool {
    let mut at = plan.bare();
    for _ in 0..LINKS {
        if joined(at).is_some() {
            return true;
        }
        let (Plan::Filter { input, .. } | Plan::Project { input, .. }) = at else { return false };
        at = input.bare();
    }
    false
}

/// Calls `each` with the number and the plan of each leaf of the chain at
/// `plan`, in order.
pub(crate) fn leaves_mut(plan: &mut Plan, each: &mut dyn FnMut(usize, &mut Plan)) {
    let mut next = 0_usize;
    walk_mut(plan, each, (&mut next, 0));
}

/// `leaves_mut`'s walk of `plan`, `depth` links down, `next` the number of
/// the next leaf.
fn walk_mut(plan: &mut Plan, each: &mut dyn FnMut(usize, &mut Plan), (next, depth): (&mut usize, usize)) {
    if depth >= LINKS || !link(plan) {
        each(*next, plan);
        *next = next.saturating_add(1);
        return;
    }
    let deeper = depth.saturating_add(1);
    if let Plan::HashJoin { left, right, .. } | Plan::OuterJoin { left, right, .. } = plan {
        walk_mut(left, each, (next, deeper));
        walk_mut(right, each, (next, deeper));
    } else if let Plan::Counted(c) = plan {
        walk_mut(&mut c.input, each, (next, deeper));
    } else if let Plan::Filter { input, .. } | Plan::Project { input, .. } = plan {
        walk_mut(input, each, (next, deeper));
    }
}

/// The leaves of the chain at `plan`, in order.
pub(super) fn leaves(plan: &Plan) -> Vec<&Plan> {
    let mut out = Vec::new();
    walk(plan, &mut out, 0);
    out
}

/// `leaves`' walk of `plan`, `depth` links down.
fn walk<'p>(plan: &'p Plan, out: &mut Vec<&'p Plan>, depth: usize) {
    if depth >= LINKS || !link(plan) {
        return out.push(plan);
    }
    let deeper = depth.saturating_add(1);
    if let Some((left, right, ..)) = joined(plan) {
        walk(left, out, deeper);
        walk(right, out, deeper);
    } else if let Plan::Filter { input, .. } | Plan::Project { input, .. } = plan.bare() {
        walk(input, out, deeper);
    }
}

/// The leaves of each join's left operand in a chain, by the operand's
/// address. One walk finds them all, so no operand's leaves are counted
/// again for each join above it.
type Lefts = HashMap<*const Plan, usize>;

/// The number of leaves of the chain at `plan`, `depth` links down, as
/// `walk` finds them. The count of each join's left operand is put in
/// `lefts`.
fn counted(plan: &Plan, depth: usize, lefts: &mut Lefts) -> usize {
    if depth >= LINKS || !link(plan) {
        return 1;
    }
    let deeper = depth.saturating_add(1);
    if let Some((left, right, ..)) = joined(plan) {
        let before = counted(left, deeper, lefts);
        lefts.insert(std::ptr::from_ref(left), before);
        return before.saturating_add(counted(right, deeper, lefts));
    }
    let (Plan::Filter { input, .. } | Plan::Project { input, .. }) = plan.bare() else { return 0 };
    counted(input, deeper, lefts)
}

/// The leaves of `left`, a join's left operand, as `counted` put them in
/// `lefts`.
fn count(left: &Plan, lefts: &Lefts) -> usize {
    lefts.get(&std::ptr::from_ref(left)).copied().unwrap_or(0)
}

/// The leaf and its column that column `column` of the rows of `plan`, a
/// chain whose first leaf is `first`, is, if it is one moved as it is.
fn origin(plan: &Plan, column: usize, (first, depth): (usize, usize), (db, lefts): (&State, &Lefts)) -> Option<(usize, usize)> {
    if depth >= LINKS || !link(plan) {
        return Some((first, column));
    }
    let deeper = depth.saturating_add(1);
    if let Some((left, right, _, held, _)) = joined(plan) {
        let at = held.or_else(|| crate::exec::batch_layout(left, db).map(|(_, width)| width))?;
        return match column.checked_sub(at) {
            None => origin(left, column, (first, deeper), (db, lefts)),
            Some(c) => origin(right, c, (first.saturating_add(count(left, lefts)), deeper), (db, lefts)),
        };
    }
    if let Plan::Project { exprs, input, .. } = plan.bare() {
        let Some(Expr::Column(c)) = exprs.get(column) else { return None };
        return origin(input, *c, (first, deeper), (db, lefts));
    }
    let Plan::Filter { input, .. } = plan.bare() else { return None };
    origin(input, column, (first, deeper), (db, lefts))
}

/// Each key of each join of the chain at `plan` that is a column of a leaf
/// on each side, as the module says. Of a chain with a LEFT join, none on
/// which nulls match is taken.
pub(super) fn keys(plan: &Plan, db: &State) -> Vec<Key> {
    let mut out = Vec::new();
    let mut lefts = Lefts::new();
    counted(plan, 0, &mut lefts);
    let outer = keys_of(plan, (0, 0), (db, &lefts), &mut out);
    out.retain(|k| !(outer && k.step.nulls));
    out
}

/// `keys`' walk of `plan`, whose first leaf is `first`, `depth` links
/// down. It gives whether the plan holds a LEFT join.
fn keys_of(plan: &Plan, (first, depth): (usize, usize), (db, lefts): (&State, &Lefts), out: &mut Vec<Key>) -> bool {
    if depth >= LINKS || !link(plan) {
        return false;
    }
    let deeper = depth.saturating_add(1);
    let Some((left, right, keys, _, outer)) = joined(plan) else {
        let (Plan::Filter { input, .. } | Plan::Project { input, .. }) = plan.bare() else { return false };
        return keys_of(input, (first, deeper), (db, lefts), out);
    };
    let second = first.saturating_add(count(left, lefts));
    for k in keys {
        let from = origin(left, k.left, (first, deeper), (db, lefts));
        let to = origin(right, k.right, (second, deeper), (db, lefts));
        if let (Some(from), Some(to)) = (from, to) {
            out.push(Key { step: Step { from, to, nulls: k.nulls }, both: !outer });
        }
    }
    let below = keys_of(left, (first, deeper), (db, lefts), out);
    keys_of(right, (second, deeper), (db, lefts), out) || below || outer
}
