//! \[DESIGN\] Outer joins for `hoist_sort_keys` (RULES.md D373). A LEFT
//! join of a chain of products whose condition reads one operand of the
//! chain is moved onto that operand. The sort keys of an ON condition over
//! both operands are made columns of one (`hoisting.rs`).
//!
//! The chain's rows are each a row of every operand. A LEFT join keeps
//! each of them once for each row of the other operand its condition is
//! true of, or once with nulls [ISO/IEC 9075:1992 §7.5 GR1c, GR5]. When
//! the condition reads, of the chain, the columns of operand X alone, the
//! rows it is true of depend on X's part of the row alone, so the join is
//! the chain with X replaced by X's LEFT join, its columns in their
//! order. That is how a scalar subquery the optimizer unnested
//! (`unnesting.rs`) is joined to the chain of its outer query, and its
//! `SINGLE`, which raises of a group of more than one row, then reads one
//! operand of the chain, the group's. The condition is then evaluated once
//! for each row of X and the other's, not once for each of them and each
//! row of the other operands. So it must not change its value from one
//! evaluation to the next. It has no subquery and nothing `found.rs` finds
//! impure. It may raise, as one evaluation raises what each would, and a
//! row of X it raises of when another operand has none is of no row the
//! statement returns (RULES.md D15).

use super::found::{Finder, Operands, pure};
use super::{Hoisted, operands_of, replaced};
use crate::logical::{Cond, Expr, LogicalPlan, OuterJoin, and_all, cond_columns, map_cond_columns, split_and};

/// An outer join, as the rule finds it.
pub(super) struct Join<'a> {
    pub(super) kind: OuterJoin,
    pub(super) cond: &'a Cond,
    pub(super) left: &'a LogicalPlan,
    pub(super) right: &'a LogicalPlan,
}

impl Join<'_> {
    /// The LEFT join moved onto the operand of the chain of products it
    /// joins, seen through a projection of its columns, whose columns its
    /// condition reads, as the module says.
    pub(super) fn moved(&self) -> Option<LogicalPlan> {
        if self.kind != OuterJoin::Left || !self.steady() {
            return None;
        }
        let width = self.left.width();
        let projected = if let LogicalPlan::Project { exprs, input } = self.left { Some((exprs, &**input)) } else { None };
        let (exprs, chain): (&[Expr], &LogicalPlan) = match projected {
            Some((exprs, input)) => (exprs.as_slice(), input),
            None => (&[], self.left),
        };
        let of_chain = |c: usize| if projected.is_some() { exprs.get(c).and_then(column_of) } else { Some(c) };
        if !matches!(chain, LogicalPlan::Product { .. }) || (0..width).any(|c| of_chain(c).is_none()) {
            return None;
        }
        let mut plans = Vec::new();
        operands_of(chain, &mut plans);
        let operands = Operands::new(plans);
        let mut read = Vec::new();
        cond_columns(self.cond, &mut read);
        let of_left: Vec<usize> = read.iter().filter(|&&c| c < width).filter_map(|&c| of_chain(c)).collect();
        let at = operands.one(&of_left)?;
        let (start, own) = (operands.starts.get(at).copied()?, (*operands.plans.get(at)?).clone());
        let (own_width, joined) = (own.width(), self.right.width());
        let cond = map_cond_columns(self.cond.clone(), &|c| match c.checked_sub(width) {
            Some(r) => own_width.saturating_add(r),
            None => of_chain(c).unwrap_or(c).saturating_sub(start),
        });
        let x = LogicalPlan::OuterJoin { kind: OuterJoin::Left, cond, left: Box::new(own), right: Box::new(self.right.clone()) };
        let mut moved = operands.plans.iter().enumerate().map(|(n, o)| if n == at { x.clone() } else { (*o).clone() });
        let product = replaced(chain, &mut moved)?;
        // The chain's columns after X's move past the other operand's.
        let end = start.saturating_add(own_width);
        let placed = |k: usize| if k >= end { k.saturating_add(joined) } else { k };
        let kept = (0..width).map(|c| Expr::Column(placed(of_chain(c).unwrap_or(c))));
        let columns = kept.chain((0..joined).map(|r| Expr::Column(end.saturating_add(r)))).collect();
        Some(LogicalPlan::Project { exprs: columns, input: Box::new(product) })
    }

    /// Whether the condition, evaluated fewer times, has the same effect,
    /// as it has no subquery and is pure.
    fn steady(&self) -> bool {
        let mut all = self.cond.subqueries().is_empty();
        self.cond.for_each_expr(&mut |e| all = all && pure(e, 0));
        all
    }

    /// The join with the sort keys of its condition over both operands
    /// made columns of one, if one has a sort key to take.
    pub(super) fn hoisted(&self) -> Option<LogicalPlan> {
        let kind = self.kind;
        let operands = Operands::new(vec![self.left, self.right]);
        let mut finder = Finder::new(&operands, false);
        let mut conjuncts = Vec::new();
        split_and(self.cond.clone(), &mut conjuncts);
        let conjuncts: Vec<Cond> = conjuncts.into_iter().map(|c| if operands.searched(&c) { finder.cond(c) } else { c }).collect();
        let mut hoisted = Hoisted::of(&operands, finder.found)?;
        let [l, r] = <[LogicalPlan; 2]>::try_from(std::mem::take(&mut hoisted.operands)).ok()?;
        let on = and_all(conjuncts.into_iter().map(|c| hoisted.cond(c)).collect())?;
        let join = LogicalPlan::OuterJoin { kind, cond: on, left: Box::new(l), right: Box::new(r) };
        Some(LogicalPlan::Project { exprs: hoisted.kept(), input: Box::new(join) })
    }
}

/// The column `e` is, if it is one.
fn column_of(e: &Expr) -> Option<usize> {
    if let Expr::Column(c) = e { Some(*c) } else { None }
}
