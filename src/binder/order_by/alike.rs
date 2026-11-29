//! [ISO/IEC 9075-2:2023 §7.17 SR26 d i 6] Expressions alike, so of every
//! row the same value. A sort key alike an item of the select list sorts by
//! its column, and an expression a window reads alike one before it is
//! computed once (`binder/window.rs`).

use crate::logical::Expr;
use crate::value::Value;

/// [ISO/IEC 9075-2:2023 §7.17 SR26 d i 6] Whether `a` and `b` are alike.
/// They are if they are the same operations on the same columns and values, so of every row the
/// same value. Any part this cannot tell of, a CASE, a predicate, a
/// subquery, a parameter or a function that is not the same one, is not.
pub(in crate::binder) fn alike(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Column(left), Expr::Column(right)) | (Expr::Outer(left, _), Expr::Outer(right, _)) => left == right,
        (Expr::Const(left), Expr::Const(right)) => same_constant(left, right),
        (Expr::Neg(left), Expr::Neg(right)) => alike(left, right),
        (Expr::Arith(l1, op1, l2), Expr::Arith(r1, op2, r2)) => op1 == op2 && alike(l1, r1) && alike(l2, r2),
        (Expr::Call(f1, left), Expr::Call(f2, right)) => {
            std::sync::Arc::ptr_eq(&f1.0, &f2.0) && left.len() == right.len() && left.iter().zip(right).all(|(l, r)| alike(l, r))
        }
        (Expr::Cast(left, t1), Expr::Cast(right, t2)) => t1 == t2 && alike(left, right),
        (Expr::Domain(left, d1), Expr::Domain(right, d2)) => std::sync::Arc::ptr_eq(d1, d2) && alike(left, right),
        (Expr::SortKey(left, c1), Expr::SortKey(right, c2)) => std::sync::Arc::ptr_eq(&c1.collation, &c2.collation) && alike(left, right),
        (
            Expr::Column(_)
            | Expr::Outer(..)
            | Expr::Const(_)
            | Expr::Neg(_)
            | Expr::Arith(..)
            | Expr::Call(..)
            | Expr::Cast(..)
            | Expr::Domain(..)
            | Expr::Warned(..)
            | Expr::SortKey(..)
            | Expr::Dynamic(_)
            | Expr::Case(..)
            | Expr::Subquery(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_),
            _,
        ) => false,
    }
}

/// Whether the constants `a` and `b` are the same value of the same kind.
/// An exact number is the same only at the same scale, so 1 and 1.0, of
/// other types, are not. An approximate one is the same only of the same
/// bits, so 0.0 and -0.0 are not. A large object, a structured value, a
/// JSON or XML value and a plug-in's value are values this cannot tell of,
/// so none is. A composite value is nested no deeper than its type, which
/// `MAX_TYPE_NESTING` bounds, so the recursion is bounded (RULES.md R-CF-6).
fn same_constant(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Char(left), Value::Char(right)) => left == right,
        (Value::Exact(left), Value::Exact(right)) => left.units == right.units && left.scale == right.scale,
        (Value::Approx(left), Value::Approx(right)) => left.to_bits() == right.to_bits(),
        (Value::DecFloat(left), Value::DecFloat(right)) => left == right,
        (Value::Binary(left), Value::Binary(right)) | (Value::Reference(left), Value::Reference(right)) => left == right,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Datetime(left), Value::Datetime(right)) => left == right,
        (Value::Interval(left), Value::Interval(right)) => left == right,
        (Value::Array(left), Value::Array(right))
        | (Value::Multiset(left), Value::Multiset(right))
        | (Value::Row(left), Value::Row(right)) => {
            left.len() == right.len() && left.iter().zip(right.iter()).all(|(l, r)| same_constant(l, r))
        }
        (
            Value::Null
            | Value::Char(_)
            | Value::Exact(_)
            | Value::Approx(_)
            | Value::DecFloat(_)
            | Value::Binary(_)
            | Value::Bool(_)
            | Value::Datetime(_)
            | Value::Interval(_)
            | Value::Lob(_)
            | Value::Array(_)
            | Value::Multiset(_)
            | Value::Row(_)
            | Value::Structured(_)
            | Value::Reference(_)
            | Value::Json(_)
            | Value::Xml(_)
            | Value::Extension(_),
            _,
        ) => false,
    }
}
