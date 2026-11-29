//! \[DESIGN\] (RULES.md D1129) The parts of a grouping written out, each
//! as a tag of its kind, then its parts. Two parts are written alike only
//! if they are the same. A value is written as the value codec writes it,
//! a data type as the log writes it, a function by its name, a collation
//! by its name and pad. A part no written plan holds, a subquery or an
//! outer reference, is not written, so neither is its plan. Each
//! expression and condition is written after `pure` found it of no more
//! than `MAX_DEPTH` levels, so the writing is as deep.

use crate::bytes::Put;
use crate::logical::{AggCall, Cond, Expr, Truth};
use crate::value::codec::put_value;
use crate::value::collation::{CollationRef, Pad};
use crate::value::types::tags::put_type;
use crate::value::{ArithOp, CompOp, Value};

/// Appends `n`.
pub(super) fn put_count(out: &mut Vec<u8>, n: usize) {
    out.put_u64(u64::try_from(n).unwrap_or(u64::MAX));
}

/// Appends each of `all`, after their count.
pub(super) fn put_counts(out: &mut Vec<u8>, all: &[usize]) {
    put_count(out, all.len());
    for &n in all {
        put_count(out, n);
    }
}

/// Appends each of `values`, after their count.
pub(super) fn put_values(out: &mut Vec<u8>, values: &[Value]) {
    put_count(out, values.len());
    for v in values {
        put_value(out, v);
    }
}

/// Appends the collation `c`, or none.
pub(super) fn put_collation(out: &mut Vec<u8>, c: Option<&CollationRef>) {
    let Some(c) = c else {
        out.put_u8(0);
        return;
    };
    out.put_u8(1);
    out.put_str(c.collation.name());
    out.put_u8(match c.pad {
        Pad::Space => 0,
        Pad::None => 1,
    });
}

/// Appends the set function `a` but for its label, which a place's own
/// names make, or gives none if a part is not written.
pub(super) fn put_set_function(out: &mut Vec<u8>, a: &AggCall) -> Option<()> {
    out.put_str(a.func.0.name());
    put_option(out, a.arg.as_ref(), put_expr)?;
    out.put_u8(u8::from(a.distinct));
    put_option(out, a.filter.as_ref(), put_cond)?;
    put_type(out, &a.result);
    Some(())
}

/// Appends `part` by `put`, or that there is none.
fn put_option<T>(out: &mut Vec<u8>, part: Option<&T>, put: fn(&mut Vec<u8>, &T) -> Option<()>) -> Option<()> {
    let Some(part) = part else {
        out.put_u8(0);
        return Some(());
    };
    out.put_u8(1);
    put(out, part)
}

/// Appends each of `exprs`, after their count.
pub(super) fn put_exprs(out: &mut Vec<u8>, exprs: &[Expr]) -> Option<()> {
    put_count(out, exprs.len());
    exprs.iter().try_for_each(|e| put_expr(out, e))
}

/// Appends `e`, or gives none of an expression not written.
fn put_expr(out: &mut Vec<u8>, e: &Expr) -> Option<()> {
    match e {
        Expr::Case(whens, otherwise) => {
            out.put_u8(6);
            put_count(out, whens.len());
            whens.iter().try_for_each(|(c, then)| put_cond(out, c).and_then(|()| put_expr(out, then)))?;
            put_expr(out, otherwise)
        }
        Expr::Cast(x, to) => {
            out.put_u8(7);
            put_type(out, to);
            put_expr(out, x)
        }
        Expr::SortKey(x, c) => {
            out.put_u8(8);
            put_collation(out, Some(c));
            put_expr(out, x)
        }
        Expr::Truth(c) => {
            out.put_u8(9);
            put_cond(out, c)
        }
        Expr::Column(_) | Expr::Const(_) | Expr::Neg(_) | Expr::Arith(..) | Expr::Call(..) => put_operation(out, e),
        Expr::Subquery(..)
        | Expr::Invoked(_)
        | Expr::NextValue(_)
        | Expr::Outer(..)
        | Expr::Dynamic(_)
        | Expr::Domain(..)
        | Expr::Warned(..) => None,
    }
}

/// Appends `e`, a column, a constant, or an operation or call on others,
/// or gives none if a part is not written.
fn put_operation(out: &mut Vec<u8>, e: &Expr) -> Option<()> {
    match e {
        Expr::Column(c) => {
            out.put_u8(1);
            put_count(out, *c);
            Some(())
        }
        Expr::Const(v) => {
            out.put_u8(2);
            put_value(out, v);
            Some(())
        }
        Expr::Neg(x) => {
            out.put_u8(3);
            put_expr(out, x)
        }
        Expr::Arith(a, op, b) => {
            out.extend([4, arith_tag(*op)]);
            put_expr(out, a)?;
            put_expr(out, b)
        }
        Expr::Call(f, args) => {
            out.put_u8(5);
            out.put_str(f.0.name());
            put_exprs(out, args)
        }
        Expr::Case(..)
        | Expr::Cast(..)
        | Expr::SortKey(..)
        | Expr::Truth(_)
        | Expr::Subquery(..)
        | Expr::Invoked(_)
        | Expr::NextValue(_)
        | Expr::Outer(..)
        | Expr::Dynamic(_)
        | Expr::Domain(..)
        | Expr::Warned(..) => put_expr(out, e),
    }
}

/// Appends `c`, or gives none of a condition not written.
pub(super) fn put_cond(out: &mut Vec<u8>, c: &Cond) -> Option<()> {
    match c {
        Cond::Const(t) => {
            out.extend([1, truth_tag(*t)]);
            Some(())
        }
        Cond::Or(a, b) => {
            out.put_u8(2);
            put_cond(out, a)?;
            put_cond(out, b)
        }
        Cond::And(a, b) => {
            out.put_u8(3);
            put_cond(out, a)?;
            put_cond(out, b)
        }
        Cond::Not(a) => {
            out.put_u8(4);
            put_cond(out, a)
        }
        Cond::Is(a, t, not) => {
            out.extend([9, truth_tag(*t), u8::from(*not)]);
            put_cond(out, a)
        }
        Cond::Compare(..) | Cond::IsNull(..) | Cond::Distinct(..) | Cond::Like(..) | Cond::Value(_) | Cond::In(..) => put_predicate(out, c),
        Cond::Exists(_) | Cond::Quantified(..) | Cond::Unique(..) | Cond::Match { .. } => None,
    }
}

/// Appends `c`, a predicate of expressions, or gives none if a part is
/// not written.
fn put_predicate(out: &mut Vec<u8>, c: &Cond) -> Option<()> {
    match c {
        Cond::Compare(a, op, b) => {
            out.extend([5, comp_tag(*op)]);
            put_expr(out, a)?;
            put_expr(out, b)
        }
        Cond::IsNull(a, not) => {
            out.extend([6, u8::from(*not)]);
            put_expr(out, a)
        }
        Cond::Distinct(a, b) => {
            out.put_u8(7);
            put_expr(out, a)?;
            put_expr(out, b)
        }
        Cond::Like(a, pattern, escape) => {
            out.put_u8(8);
            put_expr(out, a)?;
            put_expr(out, pattern)?;
            put_option(out, escape.as_ref(), put_expr)
        }
        Cond::Value(a) => {
            out.put_u8(10);
            put_expr(out, a)
        }
        Cond::In(a, set) => {
            out.put_u8(11);
            put_expr(out, a)?;
            put_values(out, set.values());
            Some(())
        }
        Cond::Const(_)
        | Cond::Or(..)
        | Cond::And(..)
        | Cond::Not(_)
        | Cond::Is(..)
        | Cond::Exists(_)
        | Cond::Quantified(..)
        | Cond::Unique(..)
        | Cond::Match { .. } => put_cond(out, c),
    }
}

/// The tag of the truth value `t`.
fn truth_tag(t: Truth) -> u8 {
    match t {
        Truth::True => 0,
        Truth::False => 1,
        Truth::Unknown => 2,
    }
}

/// The tag of the comparison `op`.
fn comp_tag(op: CompOp) -> u8 {
    match op {
        CompOp::Eq => 0,
        CompOp::Ne => 1,
        CompOp::Lt => 2,
        CompOp::Gt => 3,
        CompOp::Le => 4,
        CompOp::Ge => 5,
    }
}

/// The tag of the arithmetic operator `op`.
fn arith_tag(op: ArithOp) -> u8 {
    match op {
        ArithOp::Add => 0,
        ArithOp::Sub => 1,
        ArithOp::Mul => 2,
        ArithOp::Div => 3,
    }
}
