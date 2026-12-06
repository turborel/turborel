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
use super::kept::Place;
use super::probe::Compared;
use crate::logical::{Cond, Expr};
use crate::value::{ArithOp, CompOp, DataType, Value};

/// \[DESIGN\] RULES.md R-CF-6. The deepest run-time constant taken.
/// Deeper, it is judged in the filter, as written.
const MAX_DEPTH: usize = 64;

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

/// Whether `e` is a run-time constant, as the module says. It is made of
/// uncorrelated scalar subqueries, constants, parameters, casts, sums and
/// differences alone, and holds a subquery.
pub(super) fn run_constant(e: &Expr) -> bool {
    made_of(e, 0) && !e.all_subqueries().is_empty()
}

/// Whether `e`, `depth` below the comparison's operand, is made only of
/// what a run-time constant is made of.
fn made_of(e: &Expr, depth: usize) -> bool {
    if depth > MAX_DEPTH {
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

// Unit tests of the expressions taken as run-time constants (RULES.md
// R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
