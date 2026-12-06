use std::sync::Arc;

use super::*;
use crate::logical::{LogicalPlan, Slot, Subquery};
use crate::value::{Decimal, Spelled};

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
/// `MAX_DEPTH` is no run-time constant, and is judged as written.
#[test]
fn a_run_constant_nested_too_deep_is_not_taken() {
    let mut deep = subquery(false);
    for _ in 0..=MAX_DEPTH {
        deep = arith(deep, ArithOp::Add, int(1));
    }
    assert!(!run_constant(&deep));
    let mut shallow = subquery(false);
    for _ in 0..MAX_DEPTH {
        shallow = arith(shallow, ArithOp::Add, int(1));
    }
    assert!(run_constant(&shallow));
}

/// Verifies: [DESIGN] RULES.md D4110. The column of a comparison is
/// taken on either side, the operator turned to have it first.
#[test]
fn a_column_is_compared_on_either_side() {
    let (column, value) = (Expr::Column(2), subquery(false));
    let left = Cond::Compare(column.clone(), CompOp::Lt, value.clone());
    let right = Cond::Compare(value, CompOp::Lt, column);
    assert!(matches!(column_compared(&left), Some((2, CompOp::Lt, Expr::Subquery(..)))));
    assert!(matches!(column_compared(&right), Some((2, CompOp::Gt, Expr::Subquery(..)))));
    assert!(column_compared(&Cond::Compare(int(1), CompOp::Lt, int(2))).is_none());
}
