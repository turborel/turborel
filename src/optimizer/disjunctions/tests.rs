//! Unit tests of when the rule writes out the conditions' forms it
//! compares (RULES.md R-TEST-1, D2895).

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
/// forms it wrote out meanwhile.
fn applied(cond: Cond) -> (Option<LogicalPlan>, u64) {
    let st = State::with_builtins(Box::new(MemoryCatalog::default()));
    let plan = LogicalPlan::Filter { cond, input: Box::new(operand(2)) };
    let before = KEYS.with(std::cell::Cell::get);
    let out = FactorDisjunctions.apply(&plan, &RuleContext { db: &st, seen: &crate::physical::Seen::default() });
    (out, KEYS.with(std::cell::Cell::get).saturating_sub(before))
}

/// Verifies: [DESIGN] D2895, D35. A filter none of whose conjuncts is a
/// disjunction is left as it is, and none of its conditions' forms is
/// written out to find so. A regression test: every filter's conjuncts
/// were written out, a constant's bytes too, before the rule found it had
/// nothing to factor.
#[test]
fn a_filter_of_no_disjunction_writes_out_no_form() {
    let (out, keys) = applied(and(compared(0, CompOp::Gt, 1), compared(1, CompOp::Eq, 2)));
    assert!(out.is_none());
    assert_eq!(keys, 0);
}

/// Verifies: [DESIGN] D2895, D35 [X3.135-1986 §5.18 GR2]. A disjunction
/// whose operands share a conjunct still has it taken out, its forms
/// compared, so `(a AND x) OR (a AND y)` is `a AND (x OR y)`.
#[test]
fn a_shared_conjunct_of_a_disjunction_is_still_taken_out() {
    let a = compared(0, CompOp::Gt, 1);
    let (x, y) = (compared(1, CompOp::Eq, 2), compared(1, CompOp::Eq, 3));
    let cond = Cond::Or(Box::new(and(a.clone(), x.clone())), Box::new(and(a.clone(), y.clone())));
    let (out, keys) = applied(cond);
    let Some(LogicalPlan::Filter { cond, .. }) = out else { panic!("factored") };
    assert_eq!(format!("{cond:?}"), format!("{:?}", and(a, Cond::Or(Box::new(x), Box::new(y)))));
    assert!(keys > 0);
}
