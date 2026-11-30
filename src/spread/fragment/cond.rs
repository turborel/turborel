//! \[DESIGN\] (RULES.md D1507, D1509) A condition of a part in bytes, a
//! tag, then its fields. A truth value is a u8 (0 True, 1 False, 2
//! Unknown), and a comparison's operator as a probe's (`plan/probe.rs`).
//!
//! ```text
//! 0 constant:  truth u8
//! 1 OR | 2 AND: cond, cond
//! 3 NOT:       cond
//! 4 compare:   expr, operator u8, expr
//! 5 IS NULL:   expr, NOT u8
//! 6 DISTINCT:  expr, expr
//! 7 LIKE:      expr, pattern expr, escape (0, or 1 and an expr)
//! 8 IS:        cond, truth u8, NOT u8
//! 9 value:     expr
//! 10 IN set:   expr, values (count u32, each a value)
//! ```
//!
//! EXISTS, a quantified comparison, UNIQUE and MATCH read a subquery, and
//! keep the part home.

use std::sync::Arc;

use super::plan::probe::{op, op_tag};
use super::plan::{Reading, Writer, deeper, flag};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::logical::{Cond, Expr, InSet, Truth};
use crate::value::codec::value;

const CONSTANT: u8 = 0;
const OR: u8 = 1;
const AND: u8 = 2;
const NOT: u8 = 3;
const COMPARE: u8 = 4;
const IS_NULL: u8 = 5;
const DISTINCT: u8 = 6;
const LIKE: u8 = 7;
const IS: u8 = 8;
const VALUE: u8 = 9;
const IN: u8 = 10;

impl Writer<'_> {
    /// Writes `c`, `depth` below its part's top. None if a member cannot
    /// judge it alone.
    pub(super) fn cond(&mut self, c: &Cond, depth: usize) -> Option<()> {
        let deeper = deeper(depth)?;
        match c {
            Cond::Const(t) => {
                self.out.put_u8(CONSTANT);
                self.out.put_u8(truth_tag(*t));
                Some(())
            }
            Cond::Or(a, b) | Cond::And(a, b) => {
                self.out.put_u8(if matches!(c, Cond::Or(..)) { OR } else { AND });
                self.cond(a, deeper)?;
                self.cond(b, deeper)
            }
            Cond::Not(a) => {
                self.out.put_u8(NOT);
                self.cond(a, deeper)
            }
            Cond::Is(a, t, not) => {
                self.out.put_u8(IS);
                self.cond(a, deeper)?;
                self.out.put_u8(truth_tag(*t));
                self.flag(*not);
                Some(())
            }
            Cond::Compare(..) | Cond::IsNull(..) | Cond::Distinct(..) | Cond::Like(..) | Cond::Value(_) | Cond::In(..) => {
                self.predicate(c, deeper)
            }
            Cond::Exists(_) | Cond::Quantified(..) | Cond::Unique(..) | Cond::Match { .. } => None,
        }
    }

    /// Writes `c`, a predicate of expressions.
    fn predicate(&mut self, c: &Cond, deeper: usize) -> Option<()> {
        match c {
            Cond::Compare(a, o, b) => {
                self.out.put_u8(COMPARE);
                self.expr(a, deeper)?;
                self.out.put_u8(op_tag(*o));
                self.expr(b, deeper)
            }
            Cond::IsNull(e, not) => {
                self.out.put_u8(IS_NULL);
                self.expr(e, deeper)?;
                self.flag(*not);
                Some(())
            }
            Cond::Distinct(a, b) => {
                self.out.put_u8(DISTINCT);
                self.expr(a, deeper)?;
                self.expr(b, deeper)
            }
            Cond::Like(e, pattern, escape) => {
                self.out.put_u8(LIKE);
                self.expr(e, deeper)?;
                self.expr(pattern, deeper)?;
                self.flag(escape.is_some());
                escape.as_ref().map_or(Some(()), |x| self.expr(x, deeper))
            }
            Cond::Value(e) => {
                self.out.put_u8(VALUE);
                self.expr(e, deeper)
            }
            Cond::In(e, set) => {
                self.out.put_u8(IN);
                self.expr(e, deeper)?;
                self.count(set.values().len())?;
                set.values().iter().try_for_each(|v| self.value(v))
            }
            Cond::Const(_)
            | Cond::Or(..)
            | Cond::And(..)
            | Cond::Not(_)
            | Cond::Exists(_)
            | Cond::Quantified(..)
            | Cond::Is(..)
            | Cond::Unique(..)
            | Cond::Match { .. } => None,
        }
    }
}

/// The tag of a truth value.
fn truth_tag(t: Truth) -> u8 {
    match t {
        Truth::True => 0,
        Truth::False => 1,
        Truth::Unknown => 2,
    }
}

/// The truth value `r` holds next.
fn truth(r: &mut Reader<'_>) -> Result<Truth> {
    Ok(match r.u8()? {
        0 => Truth::True,
        1 => Truth::False,
        2 => Truth::Unknown,
        tag => return Err(r.corrupt(&format!("no truth value has tag {tag}"))),
    })
}

impl Reading<'_> {
    /// The condition `r` holds next, `depth` below its part's top.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`.
    pub(super) fn cond(&mut self, r: &mut Reader<'_>, depth: usize) -> Result<Cond> {
        let deeper = deeper(depth).ok_or_else(|| r.corrupt("a condition is nested too deep"))?;
        let c = |reading: &mut Self, at: &mut Reader<'_>| reading.cond(at, deeper).map(Box::new);
        let e = |reading: &mut Self, at: &mut Reader<'_>| reading.expr(at, deeper);
        Ok(match r.u8()? {
            CONSTANT => Cond::Const(truth(r)?),
            OR => Cond::Or(c(self, r)?, c(self, r)?),
            AND => Cond::And(c(self, r)?, c(self, r)?),
            NOT => Cond::Not(c(self, r)?),
            IS => Cond::Is(c(self, r)?, truth(r)?, flag(r)?),
            COMPARE => Cond::Compare(e(self, r)?, op(r)?, e(self, r)?),
            IS_NULL => Cond::IsNull(e(self, r)?, flag(r)?),
            DISTINCT => Cond::Distinct(e(self, r)?, e(self, r)?),
            LIKE => {
                let (x, pattern) = (e(self, r)?, e(self, r)?);
                let escape = if flag(r)? { Some(e(self, r)?) } else { None };
                Cond::Like(x, pattern, escape)
            }
            VALUE => Cond::Value(e(self, r)?),
            IN => {
                let x: Expr = e(self, r)?;
                let mut values = Vec::new();
                for _ in 0..r.u32()? {
                    values.push(value(r)?);
                }
                Cond::In(x, Arc::new(InSet::of(values)))
            }
            tag => return Err(r.corrupt(&format!("no condition has tag {tag}"))),
        })
    }
}
