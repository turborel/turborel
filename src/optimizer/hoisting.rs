//! \[DESIGN\] The sort keys of a condition over two operands made columns
//! of the one operand each reads (RULES.md D373). A conjunct of a filter
//! over a chain of products that compares the sort keys of a collation of
//! two operands' columns cannot be placed by the enumeration
//! (`physical/enumerate/extract.rs`), and the chain is then joined in the
//! order written. The expressions of one operand in a period predicate's
//! arguments are taken too, so a join keys its equalities (D581).
//!
//! The filter's condition is evaluated on every row of the product
//! [X3.135-1986 §5.20 GR2b, §5.21 GR2]. A sort key that reads one operand
//! alone, and gives the same value of the same row each time
//! (`hoisting/found.rs`), has the same value in each row of the product
//! that row is in. So it is computed once for each row of its operand, as
//! a column after the operand's. A sort key cannot raise, so computing it
//! of more rows or fewer changes nothing. The conjunct reads the column in
//! its place and moves as any. A projection over the chain keeps its own
//! columns.
//!
//! An ON condition is applied to every row of the product of its operands
//! [ISO/IEC 9075:1992 §7.5 GR1c]. A sort key of either operand is taken as
//! of a product. A part reading both operands is left, and so is the
//! condition.

mod found;
mod outer;
#[cfg(test)]
mod tests;

use super::views::substitute;
use super::{Rule, RuleContext, wrap};
use crate::logical::{Cond, Expr, LogicalPlan, map_cond_columns, map_cond_exprs, map_expr_columns, split_and};
use found::{Finder, Found, Operands};

/// The rule's name, as EXPLAIN shows it and its setting names it.
pub const HOIST_SORT_KEYS: &str = "hoist_sort_keys";

/// Sort keys of conditions over two operands made columns of the operand
/// each reads, as the module says.
pub struct HoistSortKeys;

impl Rule for HoistSortKeys {
    fn name(&self) -> &'static str {
        HOIST_SORT_KEYS
    }
    fn apply(&self, plan: &LogicalPlan, _ctx: &RuleContext<'_>) -> Option<LogicalPlan> {
        if let LogicalPlan::OuterJoin { kind, cond, left, right } = plan {
            let join = outer::Join { kind: *kind, cond, left, right };
            return join.moved().or_else(|| join.hoisted());
        }
        let LogicalPlan::Filter { cond, input } = plan else { return None };
        // A projection of columns gives one row of each of its input's,
        // so the condition is evaluated on the same rows below it.
        let projected = if let LogicalPlan::Project { exprs, input: chain } = &**input { Some((exprs, &**chain)) } else { None };
        let (exprs, chain) = match projected.filter(|(exprs, _)| exprs.iter().all(|e| matches!(e, Expr::Column(_)))) {
            Some((exprs, chain)) => (Some(exprs), chain),
            None => (None, &**input),
        };
        if !matches!(chain, LogicalPlan::Product { .. }) {
            return None;
        }
        let Some(exprs) = exprs else { return product_hoisted(cond, chain) };
        let below = map_cond_exprs(cond.clone(), &|e| substitute(e, exprs));
        Some(LogicalPlan::Project { exprs: exprs.clone(), input: Box::new(product_hoisted(&below, chain)?) })
    }
}

/// The filter of `cond` over the chain of products `chain`, hoisted, if a
/// conjunct over two operands has a sort key to take.
fn product_hoisted(cond: &Cond, chain: &LogicalPlan) -> Option<LogicalPlan> {
    let mut plans = Vec::new();
    operands_of(chain, &mut plans);
    let operands = Operands::new(plans);
    let mut finder = Finder::new(&operands, true);
    let mut conjuncts = Vec::new();
    split_and(cond.clone(), &mut conjuncts);
    let conjuncts: Vec<Cond> = conjuncts.into_iter().map(|c| if operands.searched(&c) { finder.cond(c) } else { c }).collect();
    let mut hoisted = Hoisted::of(&operands, finder.found)?;
    let mut moved = std::mem::take(&mut hoisted.operands).into_iter();
    let product = replaced(chain, &mut moved)?;
    let conds: Vec<Cond> = conjuncts.into_iter().map(|c| hoisted.cond(c)).collect();
    Some(LogicalPlan::Project { exprs: hoisted.kept(), input: Box::new(wrap(product, conds)) })
}

/// The operands of a join with the parts taken as their columns. It holds
/// where each operand's columns began and begin now, the join's columns
/// before, of each part taken its operand and its place there, and the
/// operands so made.
struct Hoisted {
    was: Vec<usize>,
    starts: Vec<usize>,
    width: usize,
    parts: Vec<(usize, usize)>,
    operands: Vec<LogicalPlan>,
}

impl Hoisted {
    /// The operands of `operands` with the parts `found` taken; none if
    /// none was found.
    fn of(operands: &Operands<'_>, found: Vec<Found>) -> Option<Hoisted> {
        if found.is_empty() {
            return None;
        }
        let mut lists = vec![Vec::new(); operands.plans.len()];
        let mut parts = Vec::with_capacity(found.len());
        for Found { at, expr } in found {
            let (plan, start) = (*operands.plans.get(at)?, operands.starts.get(at).copied()?);
            let own = map_expr_columns(expr, &|c| c.saturating_sub(start));
            let list = lists.get_mut(at)?;
            parts.push((at, plan.width().saturating_add(list.len())));
            list.push(own);
        }
        let made = lists.into_iter().enumerate().map(|(at, list)| hoisted_operand(operands, at, list));
        let made: Vec<LogicalPlan> = made.collect::<Option<_>>()?;
        let starts = made.iter().scan(0_usize, |at, o| Some(std::mem::replace(at, at.saturating_add(o.width())))).collect();
        Some(Hoisted { was: operands.starts.clone(), starts, width: operands.width, parts, operands: made })
    }

    /// The join's column `column`, among the columns of the operands as
    /// they are. Below `width` it is a column of the operands as they were,
    /// and past them the `column - width`th part taken.
    fn column(&self, column: usize) -> usize {
        let (at, offset) = if let Some(k) = column.checked_sub(self.width) {
            self.parts.get(k).copied().unwrap_or_default()
        } else {
            let at = self.was.iter().rposition(|&start| start <= column).unwrap_or_default();
            (at, column.saturating_sub(self.was.get(at).copied().unwrap_or_default()))
        };
        self.starts.get(at).copied().unwrap_or_default().saturating_add(offset)
    }

    /// `c`, over the operands as they are.
    fn cond(&self, c: Cond) -> Cond {
        map_cond_columns(c, &|col| self.column(col))
    }

    /// The columns of the operands as they were, of the join as it is.
    fn kept(&self) -> Vec<Expr> {
        (0..self.width).map(|c| Expr::Column(self.column(c))).collect()
    }
}

/// The operand `at` of `operands`, its parts `parts` after its columns.
fn hoisted_operand(operands: &Operands<'_>, at: usize, parts: Vec<Expr>) -> Option<LogicalPlan> {
    let operand = (*operands.plans.get(at)?).clone();
    if parts.is_empty() {
        return Some(operand);
    }
    let exprs = (0..operand.width()).map(Expr::Column).chain(parts).collect();
    Some(LogicalPlan::Project { exprs, input: Box::new(operand) })
}

/// The operands of the chain of products `plan`, left to right.
fn operands_of<'p>(plan: &'p LogicalPlan, out: &mut Vec<&'p LogicalPlan>) {
    if let LogicalPlan::Product { left, right } = plan {
        operands_of(left, out);
        operands_of(right, out);
    } else {
        out.push(plan);
    }
}

/// The chain of products `plan`, its operands replaced, left to right, by
/// those `moved` gives.
fn replaced(plan: &LogicalPlan, moved: &mut impl Iterator<Item = LogicalPlan>) -> Option<LogicalPlan> {
    if let LogicalPlan::Product { left, right } = plan {
        let l = replaced(left, moved)?;
        let r = replaced(right, moved)?;
        return Some(LogicalPlan::Product { left: Box::new(l), right: Box::new(r) });
    }
    moved.next()
}
