//! \[DESIGN\] A key column bounded by a run-time constant (RULES.md D4110
//! to D4113). A scalar subquery that reads nothing of the rows around it
//! has one value for the statement [ISO/IEC 9075:1992 §7.11 GR1], and so
//! has an expression of such subqueries, constants, parameters and casts
//! by sums and differences. Its value is not known as the statement is
//! planned, yet it is known before the first row of a table is read.
//! Selinger et al., "Access Path Selection in a Relational Database
//! Management System" (SIGMOD 1979, §6), evaluate such a subquery once,
//! before the query around it, and take its value as though the statement
//! had been written with it. In the terms of Neumann and Kemper,
//! "Unnesting Arbitrary Queries" (BTW 2015, §2), its dependent join has
//! no free variable, so it is an ordinary join with its one row, run
//! once.
//!
//! So a comparison of a column with one is a comparison with a value an
//! index may probe, as a `?` of a prepared statement is (`kept.rs`). The
//! planner places a null in the probe where its value goes and notes the
//! expression and its place (`RunBound`). The scan evaluates each as it
//! opens, once, and places the value (`exec/scan.rs`). Its value is cast
//! to nothing, so it is taken only of a type placed among the column's
//! values as it is (`probe::placed_as_is`). A null value makes the
//! comparison unknown for every row, so the scan reads none [X3.135-1986
//! §5.11 GR1, §5.18 GR2]. A subquery of two rows raises its cardinality
//! error as it opens [ISO/IEC 9075:1992 §7.11 GR1]. Whether it is raised
//! where no row would have been judged is the standard's choice of the
//! implementation for an inessential part (RULES.md D15).

use super::PhysicalPlanner;
use super::estimate::Known;
use super::kept::Place;
use super::probe::Compared;
use crate::logical::{Cond, Expr, run_constant, same_expr};
use crate::value::{ArithOp, CompOp, DataType, Value};

/// A run-time constant whose value a probe takes at `place`, evaluated as
/// the scan opens (`Plan::IndexScan`).
#[derive(Debug, Clone)]
pub struct RunBound {
    /// Where its value goes among the probe's values.
    pub place: Place,
    /// The expression, of no column of the rows read.
    pub expr: Expr,
}

/// A run-time constant a comparison holds, and its type.
#[derive(Clone)]
pub(super) struct Run {
    pub(super) expr: Expr,
    pub(super) data_type: DataType,
}

/// The column, the operator with the column first, and the other operand
/// of `c`, if it compares a column with another value.
fn column_compared(c: &Cond) -> Option<(usize, CompOp, &Expr)> {
    let Cond::Compare(a, op, b) = c else { return None };
    if let Expr::Column(column) = a {
        return Some((*column, *op, b));
    }
    let Expr::Column(column) = b else { return None };
    Some((*column, op.flip(), a))
}

/// \[DESIGN\] (RULES.md D4112) Of a low and a high bound of one column by
/// run-time constants a constant apart, as `S - 20` and `S` are, the share
/// of the rows between them. It is their constants' difference over the
/// column's distinct values, as its values are spread evenly, as D776
/// takes of an outer row's two bounds.
pub(super) fn band(low: &Compared, high: &Compared, known: Known<'_>) -> Option<f64> {
    let ((base, from), (other, to)) = (shifted(&low.run.as_ref()?.expr)?, shifted(&high.run.as_ref()?.expr)?);
    if !alike(base, other) {
        return None;
    }
    let distinct = known.stats?.distinct(low.column)?;
    Some(((to - from).max(1.0_f64) / distinct.max(1.0_f64)).min(1.0_f64))
}

/// `e` as an expression and the constant it is shifted by, its sum or
/// difference with an exact number, or itself shifted by none.
fn shifted(e: &Expr) -> Option<(&Expr, f64)> {
    let Expr::Arith(x, op, y) = e else { return Some((e, 0.0_f64)) };
    let Expr::Const(Value::Exact(d)) = &**y else { return None };
    match op {
        ArithOp::Add => Some((x, d.to_f64())),
        ArithOp::Sub => Some((x, -d.to_f64())),
        ArithOp::Mul | ArithOp::Div => None,
    }
}

/// Whether `one` and `other` have one value for the statement, the same
/// expression or uncorrelated subqueries of one plan written twice.
fn alike(one: &Expr, other: &Expr) -> bool {
    if let (Expr::Subquery(a, i), Expr::Subquery(b, j)) = (one, other) {
        let uncorrelated = a.outer.is_empty() && b.outer.is_empty();
        return i == j && uncorrelated && format!("{:?}", a.plan) == format!("{:?}", b.plan);
    }
    same_expr(one, other)
}

impl PhysicalPlanner<'_> {
    /// The comparisons among `conds`, over a table's columns, of a column
    /// with a run-time constant of a known type, by an operator an index
    /// range answers. Each answers its conjunct exactly, its value a null
    /// until the scan opens.
    pub(super) fn run_compared(&self, conds: &[Cond]) -> Vec<Compared> {
        let mut out = Vec::new();
        for (at, c) in conds.iter().enumerate() {
            let Some((column, op, other)) = column_compared(c) else { continue };
            if op == CompOp::Ne || !run_constant(other) {
                continue;
            }
            let Some(data_type) = self.run_type(other) else { continue };
            let run = Some(Box::new(Run { expr: other.clone(), data_type }));
            out.push(Compared { collation: None, at, exact: true, column, op, value: Value::Null, slot: None, expr: None, run });
        }
        out
    }
}

// Unit tests of the comparisons taken (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::logical::{LogicalPlan, Subquery};
    use crate::value::{Decimal, Spelled};

    /// Verifies: [DESIGN] RULES.md D4110. The column of a comparison is
    /// taken on either side, the operator turned to have it first.
    #[test]
    fn a_column_is_compared_on_either_side() {
        let int = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Numeric };
        let one = Expr::Const(Value::Exact(Decimal::new(1, 0)));
        let plan = LogicalPlan::Values { rows: vec![vec![one.clone()]], types: vec![int] };
        let (column, value) = (Expr::Column(2), Expr::Subquery(Arc::new(Subquery::new(plan, Vec::new())), 0));
        let left = Cond::Compare(column.clone(), CompOp::Lt, value.clone());
        let right = Cond::Compare(value, CompOp::Lt, column);
        assert!(matches!(column_compared(&left), Some((2, CompOp::Lt, Expr::Subquery(..)))));
        assert!(matches!(column_compared(&right), Some((2, CompOp::Gt, Expr::Subquery(..)))));
        assert!(column_compared(&Cond::Compare(one.clone(), CompOp::Lt, one)).is_none());
    }
}
