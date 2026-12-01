//! Unit tests of which parts the rule takes, onto which operand, and the
//! plans it leaves (RULES.md R-TEST-1, R-TEST-8).

use super::*;
use crate::catalog::MemoryCatalog;
use crate::db::State;
use crate::logical::{OuterJoin, Truth};
use crate::value::collation::{CASE_INSENSITIVE, CollationRef, Pad, builtin};
use crate::value::{ArithOp, CompOp, DataType, Decimal, Spelled, Value};

/// An operand of one row of `width` INTEGER columns.
fn operand(width: usize) -> LogicalPlan {
    let integer = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Integer };
    LogicalPlan::Values { rows: vec![vec![one(); width]], types: vec![integer; width] }
}

fn product(left: LogicalPlan, right: LogicalPlan) -> LogicalPlan {
    LogicalPlan::Product { left: Box::new(left), right: Box::new(right) }
}

fn arith(a: Expr, op: ArithOp, b: Expr) -> Expr {
    Expr::Arith(Box::new(a), op, Box::new(b))
}

fn one() -> Expr {
    Expr::Const(Value::Exact(Decimal::new(1, 0)))
}

/// The sort key of `e` under the collation CASE_INSENSITIVE.
fn key(e: Expr) -> Expr {
    let collation = builtin().into_iter().find(|c| c.name() == CASE_INSENSITIVE).unwrap();
    Expr::SortKey(Box::new(e), CollationRef { collation, pad: Pad::Space })
}

/// The equality of the sort keys of columns `a` and `b`.
fn keyed(a: usize, b: usize) -> Cond {
    Cond::Compare(key(Expr::Column(a)), CompOp::Eq, key(Expr::Column(b)))
}

fn greater(a: Expr, b: Expr) -> Cond {
    Cond::Compare(a, CompOp::Gt, b)
}

/// The rule applied to `plan`.
fn applied(plan: &LogicalPlan) -> Option<LogicalPlan> {
    let st = State::with_builtins(Box::new(MemoryCatalog::default()));
    HoistSortKeys.apply(plan, &RuleContext { db: &st, seen: &crate::physical::Seen::default() })
}

/// The filter of `cond` over `input`, hoisted.
fn filtered(cond: Cond, input: LogicalPlan) -> Option<LogicalPlan> {
    applied(&LogicalPlan::Filter { cond, input: Box::new(input) })
}

/// The operands of the chain under the projection and filter the rule
/// made, and the filter's condition.
fn operands_made(plan: LogicalPlan) -> (Vec<LogicalPlan>, Cond) {
    let LogicalPlan::Project { input, .. } = plan else { panic!("{plan:?}") };
    let LogicalPlan::Filter { cond, input } = *input else { panic!("filtered") };
    let mut out = Vec::new();
    operands_of(&input, &mut out);
    (out.into_iter().cloned().collect(), cond)
}

/// Verifies: [X3.135-1986 §5.20 GR2b]; [DESIGN] RULES.md D373. Of a
/// collated equality of two operands' columns, each sort key is its
/// operand's column, and the conjunct compares the columns. Of
/// `A.X / A.Y > B.Z`, which can raise, nothing is taken, as such a conjunct
/// is placed as any (RULES.md D15). The projection over the chain keeps
/// its columns.
#[test]
fn sort_keys_are_columns_of_their_operands() {
    let Some(plan) = filtered(keyed(0, 2), product(operand(2), operand(1))) else { panic!("hoisted") };
    let LogicalPlan::Project { exprs, .. } = &plan else { panic!("{plan:?}") };
    assert_eq!(format!("{exprs:?}"), format!("{:?}", [Expr::Column(0), Expr::Column(1), Expr::Column(3)]));
    let (operands, cond) = operands_made(plan);
    assert!(operands.iter().all(|o| matches!(o, LogicalPlan::Project { .. })), "{operands:?}");
    assert!(matches!(cond, Cond::Compare(Expr::Column(_), CompOp::Eq, Expr::Column(_))), "{cond:?}");
    let quotient = greater(arith(Expr::Column(0), ArithOp::Div, Expr::Column(1)), Expr::Column(2));
    assert!(filtered(quotient, product(operand(2), operand(1))).is_none());
}

/// Verifies: [ISO/IEC 9075:1992 §6.9 GR1, GR2]; [DESIGN] RULES.md D373.
/// The rule takes nothing of a conjunct whose sort key reads two operands,
/// of a CASE's result, or of a conjunct of one operand, nor of a filter
/// over no product. A sort key of an operand with an outer reference is
/// taken, as it needs no guard.
#[test]
fn what_cannot_be_taken_is_left() {
    let chain = || product(operand(2), operand(1));
    let both = Cond::Compare(key(arith(Expr::Column(0), ArithOp::Add, Expr::Column(2))), CompOp::Eq, key(one()));
    assert!(filtered(both, chain()).is_none(), "of two operands");
    let case = Expr::Case(vec![(greater(Expr::Column(2), one()), key(Expr::Column(0)))].into(), Box::new(key(Expr::Column(2))));
    assert!(filtered(Cond::Compare(case, CompOp::Eq, key(one())), chain()).is_none(), "a CASE's result");
    assert!(filtered(keyed(0, 1), chain()).is_none(), "of one operand");
    assert!(filtered(Cond::Const(Truth::True), operand(1)).is_none());
    let outer =
        LogicalPlan::Filter { cond: Cond::Compare(Expr::Column(0), CompOp::Eq, Expr::Outer(0, "X".into())), input: Box::new(operand(1)) };
    assert!(filtered(keyed(0, 2), product(operand(2), outer)).is_some());
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR1c, GR5]; [DESIGN] RULES.md D373.
/// Of a LEFT, RIGHT or FULL join's ON, a sort key of either operand is
/// taken. A quotient, which can raise, is left in its conjunct.
#[test]
fn outer_joins_take_sort_keys_of_either_operand() {
    let join = |kind: OuterJoin, cond: Cond| LogicalPlan::OuterJoin { kind, cond, left: Box::new(operand(1)), right: Box::new(operand(2)) };
    for kind in [OuterJoin::Left, OuterJoin::Right, OuterJoin::Full] {
        let Some(LogicalPlan::Project { input, .. }) = applied(&join(kind, keyed(0, 1))) else { panic!("{kind:?}") };
        let LogicalPlan::OuterJoin { left, right, .. } = *input else { panic!("joined") };
        assert!(matches!(*left, LogicalPlan::Project { .. }) && matches!(*right, LogicalPlan::Project { .. }), "{kind:?}");
    }
    let of_right = greater(arith(Expr::Column(1), ArithOp::Div, Expr::Column(2)), Expr::Column(0));
    assert!(applied(&join(OuterJoin::Left, of_right)).is_none());
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR1c]; [DESIGN] RULES.md D373, D15.
/// A LEFT join of a chain of products, through a projection of its
/// columns, whose condition reads one operand of it, is that operand's
/// LEFT join within the chain, its columns in their order, a condition
/// that can raise too. One reading two operands and a RIGHT join are left.
#[test]
fn left_joins_move_onto_the_operand_they_read() {
    let chain = || {
        let exprs = vec![Expr::Column(2), Expr::Column(0), Expr::Column(1)];
        LogicalPlan::Project { exprs, input: Box::new(product(operand(2), operand(1))) }
    };
    let join = |kind: OuterJoin, cond: Cond| LogicalPlan::OuterJoin { kind, cond, left: Box::new(chain()), right: Box::new(operand(1)) };
    let on_second = Cond::Compare(Expr::Column(0), CompOp::Eq, Expr::Column(3));
    let Some(LogicalPlan::Project { input, .. }) = applied(&join(OuterJoin::Left, on_second.clone())) else { panic!("moved") };
    let LogicalPlan::Product { left, right } = *input else { panic!("a product") };
    assert!(matches!(*left, LogicalPlan::Values { .. }) && matches!(*right, LogicalPlan::OuterJoin { .. }), "{right:?}");
    let on_both = Cond::And(Box::new(on_second.clone()), Box::new(Cond::Compare(Expr::Column(1), CompOp::Eq, Expr::Column(3))));
    assert!(applied(&join(OuterJoin::Left, on_both)).is_none());
    let raising = Cond::Compare(arith(Expr::Column(0), ArithOp::Div, Expr::Column(3)), CompOp::Eq, one());
    assert!(applied(&join(OuterJoin::Left, raising)).is_some());
    assert!(applied(&join(OuterJoin::Right, on_second)).is_none());
}
