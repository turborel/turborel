//! \[DESIGN\] Run-time constants (RULES.md D4110, D4114). A scalar subquery
//! that reads nothing of the rows around it has one value for the
//! statement [ISO/IEC 9075:1992 §7.11 GR1], and so has an expression of
//! such subqueries, constants, parameters and casts by sums and
//! differences. Selinger et al., "Access Path Selection in a Relational
//! Database Management System" (SIGMOD 1979, §6), evaluate such a
//! subquery once, before the query around it. So what it raises is of no
//! row, and a column compared with it raises nothing else.

use super::{Cond, Expr, split_and};
use crate::value::ArithOp;

/// \[DESIGN\] RULES.md R-CF-6. The deepest run-time constant taken.
/// Deeper, it is none, and is judged as written.
pub const MAX_RUN_DEPTH: usize = 64;

/// Whether `e` is a run-time constant. It is made of uncorrelated scalar
/// subqueries, constants, parameters, casts, sums and differences alone,
/// and holds a subquery.
pub fn run_constant(e: &Expr) -> bool {
    made_of(e, 0) && !e.all_subqueries().is_empty()
}

/// Whether `e`, `depth` below the operand it is of, is made only of what
/// a run-time constant is made of.
fn made_of(e: &Expr, depth: usize) -> bool {
    if depth > MAX_RUN_DEPTH {
        return false;
    }
    let deeper = depth.saturating_add(1);
    match e {
        Expr::Subquery(s, _) => s.outer.is_empty(),
        Expr::Const(_) | Expr::Dynamic(_) => true,
        Expr::Cast(x, _) => made_of(x, deeper),
        Expr::Arith(a, op, b) => matches!(op, ArithOp::Add | ArithOp::Sub) && made_of(a, deeper) && made_of(b, deeper),
        Expr::Column(_)
        | Expr::Neg(_)
        | Expr::Call(..)
        | Expr::Outer(..)
        | Expr::Case(..)
        | Expr::Domain(..)
        | Expr::SortKey(..)
        | Expr::Truth(_)
        | Expr::NextValue(_)
        | Expr::Invoked(_)
        | Expr::Warned(..) => false,
    }
}

/// Whether every conjunct of `c` that can raise is a comparison of an
/// operand that cannot with a run-time constant, so what it raises is of
/// no row (RULES.md D4114).
pub fn raises_of_no_row(c: &Cond) -> bool {
    let mut conjuncts = Vec::new();
    split_and(c.clone(), &mut conjuncts);
    conjuncts.iter().all(|each| !each.can_raise() || compared_with_run(each))
}

/// Whether `c` compares an operand that cannot raise with a run-time
/// constant.
fn compared_with_run(c: &Cond) -> bool {
    let Cond::Compare(a, _, b) = c else { return false };
    (!a.can_raise() && run_constant(b)) || (!b.can_raise() && run_constant(a))
}

// Unit tests of the expressions taken as run-time constants and of the
// conditions that raise of no row (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
