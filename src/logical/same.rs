//! \[DESIGN\] Whether two conditions or expressions are the same as written,
//! part by part, so a rule that finds a conjunct repeated compares them
//! with no text written out of either (RULES.md D2895).

use std::sync::Arc;

use super::expr::{Cond, Expr};
use crate::value::Value;

/// Whether `one` and `other` are the same condition, of the same operators over
/// the same parts. A subquery, a set of an IN predicate and a routine are
/// the same only as one bound once, a large object or an XML value never,
/// so a pair this does not know to be the same is taken as two.
#[must_use]
pub fn same_cond(one: &Cond, other: &Cond) -> bool {
    match (one, other) {
        (Cond::Const(this), Cond::Const(that)) => this == that,
        (Cond::Or(a1, a2), Cond::Or(b1, b2)) | (Cond::And(a1, a2), Cond::And(b1, b2)) => same_cond(a1, b1) && same_cond(a2, b2),
        (Cond::Not(this), Cond::Not(that)) => same_cond(this, that),
        (Cond::Compare(a1, this, a2), Cond::Compare(b1, that, b2)) => this == that && same_expr(a1, b1) && same_expr(a2, b2),
        (Cond::IsNull(this, flag), Cond::IsNull(that, flag2)) => flag == flag2 && same_expr(this, that),
        (Cond::Distinct(a1, a2), Cond::Distinct(b1, b2)) => same_expr(a1, b1) && same_expr(a2, b2),
        (Cond::Like(a1, a2, a3), Cond::Like(b1, b2, b3)) => {
            same_expr(a1, b1)
                && same_expr(a2, b2)
                && a3.as_ref().map_or(b3.is_none(), |this| b3.as_ref().is_some_and(|that| same_expr(this, that)))
        }
        (Cond::Exists(this), Cond::Exists(that)) => Arc::ptr_eq(this, that),
        (Cond::Quantified(a1, this, flag, part), Cond::Quantified(b1, that, flag2, part2)) => {
            this == that && flag == flag2 && Arc::ptr_eq(part, part2) && all_same(a1, b1)
        }
        (Cond::Is(this, part, flag), Cond::Is(that, part2, flag2)) => part == part2 && flag == flag2 && same_cond(this, that),
        (Cond::Unique(this, flag), Cond::Unique(that, flag2)) => flag == flag2 && Arc::ptr_eq(this, that),
        (
            Cond::Match { values: a1, unique: flag, match_type: part, subquery: this },
            Cond::Match { values: b1, unique: flag2, match_type: part2, subquery: that },
        ) => flag == flag2 && part == part2 && Arc::ptr_eq(this, that) && all_same(a1, b1),
        (Cond::Value(this), Cond::Value(that)) => same_expr(this, that),
        (Cond::In(this, part), Cond::In(that, part2)) => Arc::ptr_eq(part, part2) && same_expr(this, that),
        _ => false,
    }
}

/// Whether `one` and `other` are the same expression, as `same_cond` says of a
/// condition. A constant is the same as one of the same type of value
/// written alike, a number of the same digits and scale.
#[must_use]
pub fn same_expr(one: &Expr, other: &Expr) -> bool {
    match (one, other) {
        (Expr::Column(this), Expr::Column(that)) => this == that,
        (Expr::Const(this), Expr::Const(that)) => same_value(this, that),
        (Expr::Neg(this), Expr::Neg(that)) => same_expr(this, that),
        (Expr::Arith(a1, this, a2), Expr::Arith(b1, that, b2)) => this == that && same_expr(a1, b1) && same_expr(a2, b2),
        (Expr::Call(routine, this), Expr::Call(routine2, that)) => Arc::ptr_eq(&routine.0, &routine2.0) && all_same(this, that),
        (Expr::Outer(i, this), Expr::Outer(j, that)) => i == j && this == that,
        (Expr::Dynamic(this), Expr::Dynamic(that)) => this == that,
        (Expr::Case(this, otherwise), Expr::Case(that, otherwise2)) => {
            this.len() == that.len()
                && this.iter().zip(that.iter()).all(|((cond, then), (cond2, then2))| same_cond(cond, cond2) && same_expr(then, then2))
                && same_expr(otherwise, otherwise2)
        }
        (Expr::Cast(this, part), Expr::Cast(that, part2)) => part == part2 && same_expr(this, that),
        (Expr::Domain(this, part), Expr::Domain(that, part2)) => Arc::ptr_eq(part, part2) && same_expr(this, that),
        (Expr::SortKey(this, part), Expr::SortKey(that, part2)) => part == part2 && same_expr(this, that),
        (Expr::Subquery(this, i), Expr::Subquery(that, j)) => i == j && Arc::ptr_eq(this, that),
        (Expr::Truth(this), Expr::Truth(that)) => same_cond(this, that),
        (Expr::NextValue(this), Expr::NextValue(that)) => Arc::ptr_eq(this, that),
        (Expr::Invoked(this), Expr::Invoked(that)) => Arc::ptr_eq(this, that),
        (Expr::Warned(this, part), Expr::Warned(that, part2)) => part == part2 && same_expr(this, that),
        _ => false,
    }
}

/// Whether `one` and `other` are both none, or the same expression.
#[must_use]
pub fn same_held(one: Option<&Expr>, other: Option<&Expr>) -> bool {
    match (one, other) {
        (None, None) => true,
        (Some(this), Some(that)) => same_expr(this, that),
        _ => false,
    }
}

/// Whether each of `one` is the same as the one of `other` in its place.
fn all_same(one: &[Expr], other: &[Expr]) -> bool {
    one.len() == other.len() && one.iter().zip(other).all(|(this, that)| same_expr(this, that))
}

/// Whether `one` and `other` are the same value as written, of one type of value.
/// A number is of the same digits and scale, an approximate one of the same
/// bits, text and octets of the same octets.
#[must_use]
pub fn same_value(one: &Value, other: &Value) -> bool {
    match (one, other) {
        (Value::Null, Value::Null) => true,
        (Value::Char(this), Value::Char(that)) => this == that,
        (Value::Exact(this), Value::Exact(that)) => this.units == that.units && this.scale == that.scale,
        (Value::Approx(this), Value::Approx(that)) => this.to_bits() == that.to_bits(),
        (Value::DecFloat(this), Value::DecFloat(that)) => this == that,
        (Value::Binary(this), Value::Binary(that)) | (Value::Reference(this), Value::Reference(that)) => this == that,
        (Value::Bool(this), Value::Bool(that)) => this == that,
        (Value::Datetime(this), Value::Datetime(that)) => this == that,
        (Value::Interval(this), Value::Interval(that)) => this == that,
        (Value::Json(this), Value::Json(that)) => this == that,
        (Value::Array(this), Value::Array(that))
        | (Value::Multiset(this), Value::Multiset(that))
        | (Value::Row(this), Value::Row(that)) => {
            this.len() == that.len() && this.iter().zip(that.iter()).all(|(item, item2)| same_value(item, item2))
        }
        (Value::Structured(this), Value::Structured(that)) => {
            this.of == that.of
                && this.attributes.len() == that.attributes.len()
                && this.attributes.iter().zip(that.attributes.iter()).all(|(item, item2)| same_value(item, item2))
                && this.key.as_ref().map_or(that.key.is_none(), |key| that.key.as_ref().is_some_and(|key2| same_value(key, key2)))
        }
        (Value::Extension(this), Value::Extension(that)) => std::ptr::addr_eq(this.kind, that.kind) && this.bytes == that.bytes,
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
