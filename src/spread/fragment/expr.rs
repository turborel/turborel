//! \[DESIGN\] (RULES.md D1507, D1509) An expression of a part in bytes,
//! a tag, then its fields, its operands after them. An arithmetic
//! operator is a u8 (0 +, 1 -, 2 *, 3 /).
//!
//! ```text
//! 0 column:    position u32
//! 1 constant:  a value, as a statement's `?` is written too
//! 2 negation:  expr
//! 3 arithmetic: expr, operator u8, expr
//! 4 call:      function (named.rs), arguments (count u32, each an expr)
//! 5 CASE:      whens (count u32, each a cond and an expr), else expr
//! 6 CAST:      expr, data type
//! 7 domain:    expr, domain (named.rs)
//! 8 sort key:  expr, collation (named.rs)
//! 9 truth:     cond
//! 10 warned:   expr, warning (named.rs)
//! 11 row slot: index u32, data type, of a lateral step's query alone
//! ```
//!
//! An outer reference, a subquery, NEXT VALUE FOR and an invoked routine
//! keep the part home. A call of Rank by an index goes with the
//! statistics its statement read of the index (RULES.md D1578), and keeps
//! its part home if its pattern is not a constant or a `?`.

use std::sync::Arc;

use super::named::warning;
use super::plan::{Reading, Writer, deeper, position};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::logical::{Cond, Expr};
use crate::value::codec::value;
use crate::value::{ArithOp, Value};

const COLUMN: u8 = 0;
const CONSTANT: u8 = 1;
const NEGATION: u8 = 2;
const ARITHMETIC: u8 = 3;
const CALL: u8 = 4;
const CASE: u8 = 5;
const CAST: u8 = 6;
const DOMAIN: u8 = 7;
const SORT_KEY: u8 = 8;
const TRUTH: u8 = 9;
const WARNED: u8 = 10;
const ROW_SLOT: u8 = 11;

impl Writer<'_> {
    /// Writes `e`, `depth` below its part's top. None if a member cannot
    /// evaluate it alone.
    pub(super) fn expr(&mut self, e: &Expr, depth: usize) -> Option<()> {
        let deeper = deeper(depth)?;
        match e {
            Expr::Column(c) => {
                self.out.put_u8(COLUMN);
                self.position(*c)
            }
            Expr::Const(v) => {
                self.out.put_u8(CONSTANT);
                self.value(v)
            }
            Expr::Dynamic(slot) => self.dynamic(slot),
            Expr::Neg(x) => {
                self.out.put_u8(NEGATION);
                self.expr(x, deeper)
            }
            Expr::Arith(a, op, b) => {
                self.out.put_u8(ARITHMETIC);
                self.expr(a, deeper)?;
                self.out.put_u8(arith_tag(*op));
                self.expr(b, deeper)
            }
            Expr::Call(f, args) => {
                if f.0.ranks() {
                    // A lateral step's query ranks by no statistics sent.
                    if self.rows {
                        return None;
                    }
                    self.ranks(args)?;
                }
                self.out.put_u8(CALL);
                self.function(f)?;
                self.count(args.len())?;
                args.iter().try_for_each(|a| self.expr(a, deeper))
            }
            Expr::Case(whens, otherwise) => self.case(whens, otherwise, deeper),
            Expr::Cast(..) | Expr::Domain(..) | Expr::SortKey(..) | Expr::Truth(_) | Expr::Warned(..) => self.wrapped(e, deeper),
            Expr::Outer(..) | Expr::Subquery(..) | Expr::NextValue(_) | Expr::Invoked(_) => None,
        }
    }

    /// \[DESIGN\] (RULES.md D1578) Notes the index and the pattern of a call
    /// of Rank of `args`, whose statistics of the index the part carries,
    /// as the statement read them here. A call naming no index weighs by
    /// no statistics, and notes none. None if its pattern is not a
    /// constant or a `?`, as the terms it expands to are not known here.
    fn ranks(&mut self, args: &[Expr]) -> Option<()> {
        let extras = args.get(2..).unwrap_or_default();
        let named = extras.iter().find_map(|e| if let Expr::Const(Value::Char(index)) = e { Some(index.as_str()) } else { None });
        let Some(index) = named else { return Some(()) };
        let pattern = match args.get(1)? {
            Expr::Const(v) => v.clone(),
            Expr::Dynamic(slot) => self.slot_value(slot)?,
            Expr::Column(_)
            | Expr::Neg(_)
            | Expr::Arith(..)
            | Expr::Call(..)
            | Expr::Outer(..)
            | Expr::Case(..)
            | Expr::Cast(..)
            | Expr::Domain(..)
            | Expr::SortKey(..)
            | Expr::Subquery(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_)
            | Expr::Warned(..) => return None,
        };
        self.ranked.push((index.to_owned(), pattern));
        Some(())
    }

    /// Writes the slot `slot`, a `?` of the statement as its value, or
    /// \[DESIGN\] (RULES.md D1605) of a lateral step's query a slot still,
    /// filled from each row the member reads.
    fn dynamic(&mut self, slot: &crate::logical::Slot) -> Option<()> {
        if self.rows {
            self.out.put_u8(ROW_SLOT);
            self.position(slot.index)?;
            return self.data_type(&slot.data_type);
        }
        self.out.put_u8(CONSTANT);
        self.slot(slot)
    }

    /// Writes the CASE of `whens` and `otherwise`.
    fn case(&mut self, whens: &[(Cond, Expr)], otherwise: &Expr, deeper: usize) -> Option<()> {
        self.out.put_u8(CASE);
        self.count(whens.len())?;
        for (when, then) in whens {
            self.cond(when, deeper)?;
            self.expr(then, deeper)?;
        }
        self.expr(otherwise, deeper)
    }

    /// Writes `e`, an expression over one other with a type, domain,
    /// collation or warning of its own, or a condition's truth value.
    fn wrapped(&mut self, e: &Expr, deeper: usize) -> Option<()> {
        if let Expr::Truth(c) = e {
            self.out.put_u8(TRUTH);
            return self.cond(c, deeper);
        }
        let (tag, x) = match e {
            Expr::Cast(x, _) => (CAST, x),
            Expr::Domain(x, _) => (DOMAIN, x),
            Expr::SortKey(x, _) => (SORT_KEY, x),
            Expr::Warned(x, _) => (WARNED, x),
            Expr::Column(_)
            | Expr::Const(_)
            | Expr::Neg(_)
            | Expr::Arith(..)
            | Expr::Call(..)
            | Expr::Outer(..)
            | Expr::Dynamic(_)
            | Expr::Case(..)
            | Expr::Subquery(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_) => return None,
        };
        self.out.put_u8(tag);
        self.expr(x, deeper)?;
        match e {
            Expr::Cast(_, t) => self.data_type(t),
            Expr::Domain(_, checks) => self.domain(checks),
            Expr::SortKey(_, c) => self.collation(c),
            Expr::Warned(_, state) => {
                self.warning(*state);
                Some(())
            }
            Expr::Column(_)
            | Expr::Const(_)
            | Expr::Neg(_)
            | Expr::Arith(..)
            | Expr::Call(..)
            | Expr::Outer(..)
            | Expr::Dynamic(_)
            | Expr::Case(..)
            | Expr::Subquery(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_) => None,
        }
    }
}

/// The tag of an arithmetic operator.
fn arith_tag(op: ArithOp) -> u8 {
    match op {
        ArithOp::Add => 0,
        ArithOp::Sub => 1,
        ArithOp::Mul => 2,
        ArithOp::Div => 3,
    }
}

impl Reading<'_> {
    /// The expression `r` holds next, `depth` below its part's top.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`.
    pub(super) fn expr(&mut self, r: &mut Reader<'_>, depth: usize) -> Result<Expr> {
        let deeper = deeper(depth).ok_or_else(|| r.corrupt("an expression is nested too deep"))?;
        let x = |reading: &mut Self, at: &mut Reader<'_>| reading.expr(at, deeper).map(Box::new);
        Ok(match r.u8()? {
            COLUMN => Expr::Column(position(r)?),
            CONSTANT => Expr::Const(value(r)?),
            NEGATION => Expr::Neg(x(self, r)?),
            ARITHMETIC => {
                let a = x(self, r)?;
                let op = match r.u8()? {
                    0 => ArithOp::Add,
                    1 => ArithOp::Sub,
                    2 => ArithOp::Mul,
                    3 => ArithOp::Div,
                    tag => return Err(r.corrupt(&format!("no arithmetic operator has tag {tag}"))),
                };
                Expr::Arith(a, op, x(self, r)?)
            }
            CALL => {
                let f = self.function(r)?;
                let mut args = Vec::new();
                for _ in 0..r.u32()? {
                    args.push(self.expr(r, deeper)?);
                }
                Expr::Call(f, args)
            }
            CASE => self.case(r, deeper)?,
            CAST => Expr::Cast(x(self, r)?, crate::value::types::tags::data_type(r)?),
            DOMAIN => Expr::Domain(x(self, r)?, self.domain(r)?),
            SORT_KEY => Expr::SortKey(x(self, r)?, self.collation(r)?),
            TRUTH => Expr::Truth(Box::new(self.cond(r, deeper)?)),
            WARNED => Expr::Warned(x(self, r)?, warning(r)?),
            ROW_SLOT => {
                if !self.rows {
                    return Err(r.corrupt("a row slot outside a lateral step's query"));
                }
                let index = position(r)?;
                Expr::Dynamic(crate::logical::Slot { index, data_type: crate::value::types::tags::data_type(r)?, at: 0 })
            }
            tag => return Err(r.corrupt(&format!("no expression has tag {tag}"))),
        })
    }

    /// A CASE, as `Writer::case` wrote it.
    fn case(&mut self, r: &mut Reader<'_>, deeper: usize) -> Result<Expr> {
        let mut whens = Vec::new();
        for _ in 0..r.u32()? {
            let when = self.cond(r, deeper)?;
            whens.push((when, self.expr(r, deeper)?));
        }
        Ok(Expr::Case(Arc::from(whens), Box::new(self.expr(r, deeper)?)))
    }
}
