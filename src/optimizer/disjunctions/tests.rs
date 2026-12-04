//! Unit tests of which filters the rule takes apart, and of the conjuncts
//! it finds the same (RULES.md R-TEST-1, D2895).

use super::*;
use crate::catalog::MemoryCatalog;
use crate::db::State;
use crate::logical::Expr;
use crate::value::{DataType, Decimal, Spelled, Value};

/// An operand of one row of `width` INTEGER columns.
fn operand(width: usize) -> LogicalPlan {
    let integer = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Integer };
    LogicalPlan::Values { rows: vec![vec![number(1); width]], types: vec![integer; width] }
}

fn number(n: i128) -> Expr {
    Expr::Const(Value::Exact(Decimal::new(n, 0)))
}

/// Column `column` compared by `op` with `n`.
fn compared(column: usize, op: CompOp, n: i128) -> Cond {
    Cond::Compare(Expr::Column(column), op, number(n))
}

fn and(a: Cond, b: Cond) -> Cond {
    Cond::And(Box::new(a), Box::new(b))
}

/// The rule applied to the filter of `cond` over two columns, and the
/// filters it took apart meanwhile.
fn applied(cond: Cond) -> (Option<LogicalPlan>, u64) {
    let st = State::with_builtins(Box::new(MemoryCatalog::default()));
    let plan = LogicalPlan::Filter { cond, input: Box::new(operand(2)) };
    let before = TAKEN.with(std::cell::Cell::get);
    let out = FactorDisjunctions.apply(&plan, &RuleContext { db: &st, seen: &crate::physical::Seen::default() });
    (out, TAKEN.with(std::cell::Cell::get).saturating_sub(before))
}

/// Verifies: [DESIGN] D2895, D35. A filter none of whose conjuncts is a
/// disjunction is left as it is, and not taken apart to find so. A
/// regression test: every filter's conjuncts were taken apart and written
/// out as text, a constant's bytes too, before the rule found it had
/// nothing to factor.
#[test]
fn a_filter_of_no_disjunction_is_not_taken_apart() {
    let (out, taken) = applied(and(compared(0, CompOp::Gt, 1), compared(1, CompOp::Eq, 2)));
    assert!(out.is_none());
    assert_eq!(taken, 0);
}

/// Verifies: [DESIGN] D2895, D35 [X3.135-1986 §5.18 GR2, §5.11 GR4]. A
/// disjunction whose operands share a conjunct still has it taken out,
/// found the same part by part, so `(a AND x) OR (a AND y)` is
/// `a AND (x OR y)`, an equality the same with its operands in either
/// order. One of other constants shares none.
#[test]
fn a_shared_conjunct_of_a_disjunction_is_still_taken_out() {
    let a = compared(0, CompOp::Gt, 1);
    let (x, y) = (compared(1, CompOp::Gt, 2), compared(1, CompOp::Gt, 3));
    let cond = Cond::Or(Box::new(and(a.clone(), x.clone())), Box::new(and(a.clone(), y.clone())));
    let (out, taken) = applied(cond);
    let Some(LogicalPlan::Filter { cond, .. }) = out else { panic!("factored") };
    assert!(same_cond(&cond, &and(a.clone(), Cond::Or(Box::new(x.clone()), Box::new(y.clone())))), "{cond:?}");
    assert_eq!(taken, 1);
    let e = compared(0, CompOp::Eq, 5);
    let flipped = Cond::Compare(number(5), CompOp::Eq, Expr::Column(0));
    let (out, _) = applied(Cond::Or(Box::new(and(e.clone(), x.clone())), Box::new(and(flipped, y.clone()))));
    let Some(LogicalPlan::Filter { cond, .. }) = out else { panic!("factored, either order") };
    assert!(same_cond(&cond, &and(e, Cond::Or(Box::new(x.clone()), Box::new(y.clone())))), "{cond:?}");
    let other = Cond::Or(Box::new(and(compared(0, CompOp::Gt, 4), x)), Box::new(and(a, y)));
    assert!(applied(other).0.is_none(), "no conjunct shared");
}
