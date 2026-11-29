//! \[DESIGN\] Calls of scalar functions prepared of their constant
//! operands (RULES.md D53, D85). A function may give an equivalent
//! implementation of itself for the operands known as the plan is made
//! (`ScalarFunction::specialize`). Constant folding also finds operands
//! made of parameters. An expression that fails or warns stays to be
//! evaluated as the statement runs, so a CASE branch passed over raises
//! nothing (RULES.md D15). The parser's limits bound the depth walked.

use std::sync::Arc;

use crate::db::State;
use crate::logical::{Cond, Expr};
use crate::memory::MemoryBudget;
use crate::value::Value;

/// The budget prepared state draws on, if the rule `constant_folding` is
/// installed and on in `state`, so a plan reused prepares only then.
pub(crate) fn budget(state: &State) -> Option<&Arc<MemoryBudget>> {
    state.optimizer.enabled(super::CONSTANT_FOLDING, &state.settings).then_some(&state.memory)
}

/// `expr` folded and its calls prepared, if `budget` is given.
pub(crate) fn expression(expr: Expr, budget: Option<&Arc<MemoryBudget>>) -> Expr {
    let Some(budget) = budget else { return expr };
    super::folding::fold_expr(&expr, budget).unwrap_or(expr)
}

/// `cond`, each expression of it as `expression` makes it.
pub(crate) fn condition(cond: Cond, budget: Option<&Arc<MemoryBudget>>) -> Cond {
    match budget {
        Some(budget) => cond.map_exprs(&mut |expr| expression(expr, Some(budget))),
        None => cond,
    }
}

/// `cond` of an index join, its calls prepared of the outer row `outer`,
/// whose columns are constant for one probe. Only the calls' implementations
/// change. Every expression and the whole condition stay in place, so an
/// empty probe evaluates nothing and errors stay lazy.
pub(crate) fn joining(cond: &Cond, outer: &[Value], budget: &Arc<MemoryBudget>) -> Cond {
    cond.clone().map_exprs(&mut |expr| joined(expr, outer, budget))
}

/// `expr`, each call whose arguments are columns of `outer` or constants
/// prepared of them.
fn joined(expr: Expr, outer: &[Value], budget: &Arc<MemoryBudget>) -> Expr {
    let expr = expr.map_children(&mut |child| joined(child, outer, budget));
    let Expr::Call(function, args) = &expr else { return expr };
    let constants: Vec<_> = args
        .iter()
        .map(|arg| match arg {
            Expr::Column(at) => outer.get(*at),
            Expr::Const(value) => Some(value),
            Expr::Arith(..)
            | Expr::Neg(_)
            | Expr::Call(..)
            | Expr::Outer(..)
            | Expr::Dynamic(_)
            | Expr::Case(..)
            | Expr::Cast(..)
            | Expr::Domain(..)
            | Expr::Warned(..)
            | Expr::SortKey(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_)
            | Expr::Subquery(..) => None,
        })
        .collect();
    match function.0.specialize(&constants, budget) {
        Some(prepared) => Expr::Call(prepared, args.clone()),
        None => expr,
    }
}

/// `expr` prepared, if it is a call that its constant arguments prepare.
pub(super) fn call(expr: &Expr, budget: &Arc<MemoryBudget>) -> Option<Expr> {
    let Expr::Call(function, args) = expr else { return None };
    let constants: Vec<_> = args.iter().map(|arg| if let Expr::Const(value) = arg { Some(value) } else { None }).collect();
    function.0.specialize(&constants, budget).map(|prepared| Expr::Call(prepared, args.clone()))
}
