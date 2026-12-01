//! Tests of the order a filter judges its conjuncts in.

use super::{cost, ranked};
use crate::logical::{Cond, Expr};
use crate::physical::CostModel;
use crate::physical::estimate::Known;
use crate::value::{ArithOp, CompOp, Decimal, Value};

/// A constant `n`.
fn constant(n: i64) -> Expr {
    Expr::Const(Value::Exact(Decimal::new(n.into(), 0)))
}

/// Column `c` compared by `op` with `n`.
fn compared(c: usize, op: CompOp, n: i64) -> Cond {
    Cond::Compare(Expr::Column(c), op, constant(n))
}

/// The columns each of `conds` compares, in their order.
fn columns(conds: &[Cond]) -> Vec<usize> {
    conds
        .iter()
        .filter_map(|c| {
            if let Cond::Compare(Expr::Column(c), ..) = c {
                return Some(*c);
            }
            None
        })
        .collect()
}

/// Verifies: [DESIGN] (RULES.md D650) Of conjuncts of the same cost, the
/// one dropping more rows is judged first, as an equality, keeping one row in
/// a hundred by default, before an order comparison, keeping a third,
/// though written after it.
#[test]
fn the_conjunct_dropping_more_is_judged_first() {
    let model = CostModel::default();
    let known = Known { stats: None, cost: &model };
    let conds = vec![compared(0, CompOp::Gt, 5), compared(1, CompOp::Eq, 7)];
    assert_eq!(columns(&ranked(conds, known)), vec![1, 0]);
}

/// Verifies: [DESIGN] (RULES.md D650) Of conjuncts dropping the same
/// share, the cheaper is judged first, a column compared with a constant
/// before a comparison of two columns, which a program evaluates. And
/// conjuncts of the same rank keep their written order.
#[test]
fn the_cheaper_conjunct_is_judged_first_and_ties_keep_their_order() {
    let model = CostModel::default();
    let known = Known { stats: None, cost: &model };
    let two = Cond::Compare(Expr::Column(2), CompOp::Gt, Expr::Column(3));
    let conds = vec![two, compared(0, CompOp::Gt, 5), compared(1, CompOp::Lt, 5)];
    assert_eq!(columns(&ranked(conds, known)), vec![0, 1, 2]);
    assert!(cost(&compared(0, CompOp::Gt, 5)) < cost(&Cond::Compare(Expr::Column(2), CompOp::Gt, Expr::Column(3))));
}

/// Verifies: [DESIGN] [ISO/IEC 9075:1992 §3.3.4.4] (RULES.md D650, D15) A
/// filter one of whose conjuncts can raise an error is ranked as any other,
/// that conjunct, of arithmetic, after the plain comparisons, as it is
/// inessential of a row one of them is false of.
#[test]
fn a_filter_that_can_raise_is_ranked() {
    let model = CostModel::default();
    let known = Known { stats: None, cost: &model };
    let sum = Expr::Arith(Box::new(Expr::Column(0)), ArithOp::Add, Box::new(constant(1)));
    let raising = Cond::Compare(sum, CompOp::Gt, constant(5));
    let conds = vec![raising, compared(2, CompOp::Gt, 5), compared(1, CompOp::Eq, 7)];
    let ranked = ranked(conds, known);
    assert_eq!(columns(&ranked), vec![1, 2]);
    assert!(ranked.last().is_some_and(Cond::can_raise), "{ranked:?}");
}
