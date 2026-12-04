//! \[DESIGN\] Whether two conditions or expressions are the same as written,
//! part by part, so a rule that finds a conjunct repeated compares them
//! with no text written out of either (RULES.md D2895).

use std::sync::Arc;

use super::expr::{Cond, Expr};
use crate::value::Value;

/// Whether `a` and `b` are the same condition, of the same operators over
/// the same parts. A subquery, a set of an IN predicate and a routine are
/// the same only as one bound once, a large object or an XML value never,
/// so a pair this does not know to be the same is taken as two.
#[must_use]
pub fn same_cond(a: &Cond, b: &Cond) -> bool {
    match (a, b) {
        (Cond::Const(x), Cond::Const(y)) => x == y,
        (Cond::Or(a1, a2), Cond::Or(b1, b2)) | (Cond::And(a1, a2), Cond::And(b1, b2)) => same_cond(a1, b1) && same_cond(a2, b2),
        (Cond::Not(x), Cond::Not(y)) => same_cond(x, y),
        (Cond::Compare(a1, x, a2), Cond::Compare(b1, y, b2)) => x == y && same_expr(a1, b1) && same_expr(a2, b2),
        (Cond::IsNull(x, p), Cond::IsNull(y, q)) => p == q && same_expr(x, y),
        (Cond::Distinct(a1, a2), Cond::Distinct(b1, b2)) => same_expr(a1, b1) && same_expr(a2, b2),
        (Cond::Like(a1, a2, a3), Cond::Like(b1, b2, b3)) => {
            same_expr(a1, b1) && same_expr(a2, b2) && a3.as_ref().map_or(b3.is_none(), |x| b3.as_ref().is_some_and(|y| same_expr(x, y)))
        }
        (Cond::Exists(x), Cond::Exists(y)) => Arc::ptr_eq(x, y),
        (Cond::Quantified(a1, x, p, s), Cond::Quantified(b1, y, q, t)) => x == y && p == q && Arc::ptr_eq(s, t) && all_same(a1, b1),
        (Cond::Is(x, s, p), Cond::Is(y, t, q)) => s == t && p == q && same_cond(x, y),
        (Cond::Unique(x, p), Cond::Unique(y, q)) => p == q && Arc::ptr_eq(x, y),
        (
            Cond::Match { values: a1, unique: p, match_type: s, subquery: x },
            Cond::Match { values: b1, unique: q, match_type: t, subquery: y },
        ) => p == q && s == t && Arc::ptr_eq(x, y) && all_same(a1, b1),
        (Cond::Value(x), Cond::Value(y)) => same_expr(x, y),
        (Cond::In(x, s), Cond::In(y, t)) => Arc::ptr_eq(s, t) && same_expr(x, y),
        _ => false,
    }
}

/// Whether `a` and `b` are the same expression, as `same_cond` says of a
/// condition. A constant is the same as one of the same type of value
/// written alike, a number of the same digits and scale.
#[must_use]
pub fn same_expr(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Column(x), Expr::Column(y)) => x == y,
        (Expr::Const(x), Expr::Const(y)) => same_value(x, y),
        (Expr::Neg(x), Expr::Neg(y)) => same_expr(x, y),
        (Expr::Arith(a1, x, a2), Expr::Arith(b1, y, b2)) => x == y && same_expr(a1, b1) && same_expr(a2, b2),
        (Expr::Call(f, x), Expr::Call(g, y)) => Arc::ptr_eq(&f.0, &g.0) && all_same(x, y),
        (Expr::Outer(i, x), Expr::Outer(j, y)) => i == j && x == y,
        (Expr::Dynamic(x), Expr::Dynamic(y)) => x == y,
        (Expr::Case(x, p), Expr::Case(y, q)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|((c, e), (d, f))| same_cond(c, d) && same_expr(e, f)) && same_expr(p, q)
        }
        (Expr::Cast(x, s), Expr::Cast(y, t)) => s == t && same_expr(x, y),
        (Expr::Domain(x, s), Expr::Domain(y, t)) => Arc::ptr_eq(s, t) && same_expr(x, y),
        (Expr::SortKey(x, s), Expr::SortKey(y, t)) => s == t && same_expr(x, y),
        (Expr::Subquery(x, i), Expr::Subquery(y, j)) => i == j && Arc::ptr_eq(x, y),
        (Expr::Truth(x), Expr::Truth(y)) => same_cond(x, y),
        (Expr::NextValue(x), Expr::NextValue(y)) => Arc::ptr_eq(x, y),
        (Expr::Invoked(x), Expr::Invoked(y)) => Arc::ptr_eq(x, y),
        (Expr::Warned(x, s), Expr::Warned(y, t)) => s == t && same_expr(x, y),
        _ => false,
    }
}

/// Whether `a` and `b` are both none, or the same expression.
#[must_use]
pub fn same_held(a: Option<&Expr>, b: Option<&Expr>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => same_expr(x, y),
        _ => false,
    }
}

/// Whether each of `a` is the same as the one of `b` in its place.
fn all_same(a: &[Expr], b: &[Expr]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_expr(x, y))
}

/// Whether `a` and `b` are the same value as written, of one type of value.
/// A number is of the same digits and scale, an approximate one of the same
/// bits, text and octets of the same octets.
#[must_use]
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Char(x), Value::Char(y)) => x == y,
        (Value::Exact(x), Value::Exact(y)) => x.units == y.units && x.scale == y.scale,
        (Value::Approx(x), Value::Approx(y)) => x.to_bits() == y.to_bits(),
        (Value::DecFloat(x), Value::DecFloat(y)) => x == y,
        (Value::Binary(x), Value::Binary(y)) | (Value::Reference(x), Value::Reference(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Datetime(x), Value::Datetime(y)) => x == y,
        (Value::Interval(x), Value::Interval(y)) => x == y,
        (Value::Json(x), Value::Json(y)) => x == y,
        (Value::Array(x), Value::Array(y)) | (Value::Multiset(x), Value::Multiset(y)) | (Value::Row(x), Value::Row(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| same_value(p, q))
        }
        (Value::Structured(x), Value::Structured(y)) => {
            x.of == y.of
                && x.attributes.len() == y.attributes.len()
                && x.attributes.iter().zip(y.attributes.iter()).all(|(p, q)| same_value(p, q))
                && x.key.as_ref().map_or(y.key.is_none(), |p| y.key.as_ref().is_some_and(|q| same_value(p, q)))
        }
        (Value::Extension(x), Value::Extension(y)) => std::ptr::addr_eq(x.kind, y.kind) && x.bytes == y.bytes,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{CompOp, Decimal};

    fn number(units: i128, scale: u32) -> Expr {
        Expr::Const(Value::Exact(Decimal::new(units, scale)))
    }

    fn text(t: &str) -> Expr {
        Expr::Const(Value::Char(t.into()))
    }

    /// Verifies: [DESIGN] RULES.md D2895. Conditions of the same operators
    /// over the same columns and constants are the same, and a constant of
    /// other text, other digits or another scale, or another operator or
    /// column, makes them two.
    #[test]
    fn conditions_are_the_same_part_by_part() {
        let eq = |column: usize, e: Expr| Cond::Compare(Expr::Column(column), CompOp::Eq, e);
        assert!(same_cond(&eq(0, text("a")), &eq(0, text("a"))));
        assert!(!same_cond(&eq(0, text("a")), &eq(0, text("b"))));
        assert!(same_cond(&eq(1, number(10, 1)), &eq(1, number(10, 1))));
        assert!(!same_cond(&eq(1, number(10, 1)), &eq(1, number(1, 0))), "another scale");
        assert!(!same_cond(&eq(1, number(10, 1)), &eq(2, number(10, 1))), "another column");
        let lt = Cond::Compare(Expr::Column(1), CompOp::Lt, number(10, 1));
        assert!(!same_cond(&eq(1, number(10, 1)), &lt), "another operator");
        let both = |x: Cond| Cond::And(Box::new(x.clone()), Box::new(Cond::Not(Box::new(x))));
        assert!(same_cond(&both(eq(0, text("a"))), &both(eq(0, text("a")))));
        assert!(!same_cond(&both(eq(0, text("a"))), &both(eq(0, text("c")))));
    }
}
