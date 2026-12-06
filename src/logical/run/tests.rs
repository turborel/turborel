use std::sync::Arc;

use super::*;
use crate::logical::{LogicalPlan, Slot, Subquery};
use crate::value::{CompOp, DataType, Decimal, Spelled, Value};

const INT: DataType = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Numeric };

fn int(n: i128) -> Expr {
    Expr::Const(Value::Exact(Decimal::new(n, 0)))
}

/// A scalar subquery of one constant, correlated by one outer reference
/// if `correlated`.
fn subquery(correlated: bool) -> Expr {
    let plan = LogicalPlan::Values { rows: vec![vec![int(7)]], types: vec![INT] };
    let outer = if correlated { vec![Expr::Column(0)] } else { Vec::new() };
    Expr::Subquery(Arc::new(Subquery::new(plan, outer)), 0)
}

fn arith(a: Expr, op: ArithOp, b: Expr) -> Expr {
    Expr::Arith(Box::new(a), op, Box::new(b))
}

/// Verifies: [DESIGN] RULES.md D4110. A run-time constant is an
/// uncorrelated scalar subquery, alone or in a sum or difference with
/// constants, parameters and casts. MC/DC pairs: a subquery with no outer
/// reference is one and a correlated one is not; a difference is one and a
/// product of the same operands is not; a sum is one with either operand
/// changed to a column it is not; an expression of the same parts but no
/// subquery is not.
#[test]
fn run_constants_are_uncorrelated_subqueries_shifted() {
    let slot = Expr::Dynamic(Slot { index: 0, data_type: INT, at: 0 });
    assert!(run_constant(&subquery(false)));
    assert!(!run_constant(&subquery(true)));
    assert!(run_constant(&arith(subquery(false), ArithOp::Sub, int(20))));
    assert!(!run_constant(&arith(subquery(false), ArithOp::Mul, int(20))));
    assert!(run_constant(&arith(slot.clone(), ArithOp::Add, subquery(false))));
    assert!(!run_constant(&arith(Expr::Column(1), ArithOp::Add, subquery(false))));
    assert!(!run_constant(&arith(subquery(false), ArithOp::Add, Expr::Column(1))));
    assert!(run_constant(&Expr::Cast(Box::new(subquery(false)), INT)));
    assert!(!run_constant(&arith(slot, ArithOp::Add, int(1))));
    assert!(!run_constant(&Expr::Neg(Box::new(subquery(false)))));
}

/// Verifies: [DESIGN] RULES.md R-CF-6, D4110. A sum nested past
/// `MAX_RUN_DEPTH` is no run-time constant, and is judged as written.
#[test]
fn a_run_constant_nested_too_deep_is_not_taken() {
    let mut deep = subquery(false);
    for _ in 0..=MAX_RUN_DEPTH {
        deep = arith(deep, ArithOp::Add, int(1));
    }
    assert!(!run_constant(&deep));
    let mut shallow = subquery(false);
    for _ in 0..MAX_RUN_DEPTH {
        shallow = arith(shallow, ArithOp::Add, int(1));
    }
    assert!(run_constant(&shallow));
}

/// Verifies: [DESIGN] RULES.md D4114. A condition raises of no row if each
/// conjunct that can raise compares a column with a run-time constant.
/// MC/DC pairs: such a comparison alone does, and one whose other operand
/// can raise too does not; a conjunct that cannot raise beside it does,
/// and one with a correlated subquery does not.
#[test]
fn a_comparison_with_a_run_constant_raises_of_no_row() {
    let compare = |a: Expr, b: Expr| Cond::Compare(a, CompOp::Lt, b);
    let and = |a: Cond, b: Cond| Cond::And(Box::new(a), Box::new(b));
    let bounded = compare(Expr::Column(0), arith(subquery(false), ArithOp::Sub, int(20)));
    assert!(raises_of_no_row(&bounded));
    assert!(!raises_of_no_row(&compare(subquery(false), subquery(false))));
    assert!(raises_of_no_row(&and(compare(Expr::Column(1), int(3)), bounded.clone())));
    assert!(!raises_of_no_row(&and(compare(Expr::Column(1), subquery(true)), bounded)));
}
