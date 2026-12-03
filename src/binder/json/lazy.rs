//! [ISO/IEC 9075-2:2023 §9.48 GR4c iii, GR5d] JSON_VALUE of a DEFAULT
//! that can raise an exception condition, bound so that the DEFAULT's
//! `<value expression>` VE is evaluated only when its behavior is taken.
//!
//! A DEFAULT that draws a value of a sequence generator is left an
//! argument, with the operator's other DEFAULTs. NEXT VALUE FOR draws once
//! of each row whatever is taken [§6.14 GR1a], and is in no CASE [§6.14 SR2].
//!
//! A call evaluates every argument first, so such a VE is no argument.
//! The operator is bound as one call that evaluates its path once of each
//! row and a DEFAULT's VE only when its behavior is taken
//! (`JsonValueOnce`, `functions/json/lazy.rs`). VE's columns, outer
//! references and dynamic parameters are its arguments past the
//! operator's. A VE that has a subquery or invokes a routine is planned
//! and run by its statement, so that operator is bound as a CASE of which
//! behavior it takes (`JsonValueTaken`):
//!
//! ```text
//! CASE WHEN taken = 0 THEN JSON_VALUE (... ERROR ON EMPTY ERROR ON ERROR)
//!      WHEN taken = 1 THEN <ON EMPTY branch>
//!      ELSE CAST (VE2 AS DT) END
//! ```
//!
//! where the first WHEN's call is the operator with its DEFAULTs ERROR,
//! never taken there. \[GR4c iii\] The ON EMPTY branch is `CAST (VE1 AS
//! DT)`, of which an exception condition is replaced as ON ERROR says. If
//! ON ERROR is not ERROR, the branch is `CASE WHEN <the cast fails> THEN
//! <ON ERROR's value> ELSE CAST (VE1 AS DT) END` (`JsonCastFails`).
//! \[GR5d i\] An exception of `CAST (VE2 AS DT)` is raised. \[DESIGN\] An
//! exception VE raises as it is evaluated, before the cast, is raised as
//! it is. A CASE catches nothing, and §9.48 replaces what "this `<cast
//! specification>`" raises, read as the cast's own.
//!
//! Of the CASE, the operator's path is evaluated twice of a row that takes
//! no DEFAULT, as RULES.md D84 accepts. The statement finds a subquery
//! or an invocation by walking its expressions, to keep its plan and to
//! keep it off parallel workers (`physical/parallel.rs`), and a call is
//! opaque to that walk, so VE stays in the plan. A DEFAULT that can
//! neither raise nor draw is still an argument (`binder/json.rs`), as no
//! row could tell when it is evaluated.

use std::sync::Arc;

use super::super::Binder;
use crate::error::Result;
use crate::functions::{
    Defaulted, JsonCall, JsonCastFails, JsonOperation, JsonValueOnce, JsonValueTaken, ScalarRef, TAKEN_EMPTY, TAKEN_VALUE, ValueSlot,
};
use crate::json::Path;
use crate::logical::{Cond, Expr, render_expr};
use crate::value::{CompOp, DataType, Decimal, Value};

/// A JSON_VALUE as `binder/json.rs` bound it. It holds its path's text and parse,
/// its PASSING arguments' identifiers and FORMAT JSON, and its operation.
pub(super) struct Bound<'a> {
    /// The `<JSON path specification>` as written.
    pub(super) text: &'a str,
    /// It parsed.
    pub(super) path: &'a Path,
    /// Each `<JSON argument>`'s identifier, and whether it is FORMAT JSON.
    pub(super) passing: &'a [(String, bool)],
    /// The operation, `JsonOperation::Value` if JSON_VALUE.
    pub(super) operation: &'a JsonOperation,
}

impl Binder<'_> {
    /// The JSON_VALUE `bound`, of its operands `exprs` of `types` bound,
    /// as the module's CASE, if a DEFAULT of it can raise an exception
    /// condition and none draws a value; none if none can raise, one
    /// draws, or it is not JSON_VALUE.
    ///
    /// # Errors
    ///
    /// As a DEFAULT's cast to the returned type is bound.
    pub(super) fn lazy_value(&self, bound: &Bound<'_>, exprs: &[Expr], types: &[DataType]) -> Result<Option<Expr>> {
        let JsonOperation::Value { returning, on_empty, on_error } = bound.operation else { return Ok(None) };
        let arguments = bound.passing.len().saturating_add(1);
        let (Some((operands, defaults)), Some(default_types)) = (exprs.split_at_checked(arguments), types.get(arguments..)) else {
            return Ok(None);
        };
        if defaults.iter().any(Expr::draws) || !defaults.iter().any(Expr::can_raise) {
            return Ok(None);
        }
        if let Some(once) = self.once(bound, operands, (defaults, default_types))? {
            return Ok(Some(once));
        }
        let mut written = Vec::with_capacity(defaults.len());
        for (e, t) in defaults.iter().zip(default_types) {
            let (cast, _) = self.cast_bound((e.clone(), t.clone()), returning.clone())?;
            written.push((e.clone(), cast));
        }
        let mut written = written.into_iter();
        let empty = (*on_empty == ValueSlot::Default).then(|| written.next()).flatten();
        let error = (*on_error == ValueSlot::Default).then(|| written.next()).flatten().map(|(_, cast)| cast);
        let call = |operation| JsonCall::new(bound.text, bound.path.clone(), bound.passing.to_vec(), operation);
        let taken = Expr::Call(ScalarRef(Arc::new(JsonValueTaken::new(call(bound.operation.clone())))), operands.to_vec());
        let none_taken = JsonOperation::Value { returning: returning.clone(), on_empty: unless(*on_empty), on_error: unless(*on_error) };
        let value = Expr::Call(ScalarRef(Arc::new(call(none_taken))), operands.to_vec());
        let empty = empty.map(|(raw, cast)| on_empty_branch(raw, cast, (returning, *on_error), error.clone()));
        let otherwise = match (empty, error) {
            (Some(empty), Some(error)) => Expr::Case(vec![(is(&taken, TAKEN_EMPTY), empty)].into(), Box::new(error)),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => return Ok(None),
        };
        Ok(Some(Expr::Case(vec![(is(&taken, TAKEN_VALUE), value)].into(), Box::new(otherwise))))
    }
}

impl Binder<'_> {
    /// The JSON_VALUE `bound`, of its operands `operands` and its DEFAULTs
    /// `defaults` of their types, as one call that evaluates its path once
    /// of each row (`JsonValueOnce`). Each DEFAULT's columns, outer
    /// references and dynamic parameters are its arguments past the
    /// operands. None if a DEFAULT, or its cast, has a subquery or invokes
    /// a routine, as the statement plans and runs those, so the CASE is
    /// bound.
    ///
    /// # Errors
    ///
    /// As a DEFAULT's cast to the returned type is bound.
    fn once(&self, bound: &Bound<'_>, operands: &[Expr], (defaults, types): (&[Expr], &[DataType])) -> Result<Option<Expr>> {
        let JsonOperation::Value { returning, on_empty, on_error } = bound.operation else { return Ok(None) };
        let (mut read, mut written, mut shown) = (Vec::new(), Vec::new(), Vec::new());
        for (e, t) in defaults.iter().zip(types) {
            let (cast, _) = self.cast_bound((Expr::Column(0), t.clone()), returning.clone())?;
            if !evaluable(e) || !evaluable(&cast) {
                return Ok(None);
            }
            let value = lifted(e.clone(), &mut read);
            shown.push(render_expr(&value, &[]));
            written.push(Defaulted { value, cast });
        }
        let deterministic = defaults.iter().all(fixed);
        let mut written = written.into_iter();
        let empty = (*on_empty == ValueSlot::Default).then(|| written.next()).flatten();
        let error = (*on_error == ValueSlot::Default).then(|| written.next()).flatten();
        let call = JsonCall::new(bound.text, bound.path.clone(), bound.passing.to_vec(), bound.operation.clone());
        let once = JsonValueOnce::new(call, (empty, error), &shown.join(", "), deterministic);
        Ok(Some(Expr::Call(ScalarRef(Arc::new(once)), operands.iter().cloned().chain(read).collect())))
    }
}

/// `e` with each column, outer reference and dynamic parameter it reads
/// pushed to `read` and read as the column of its place there.
fn lifted(e: Expr, read: &mut Vec<Expr>) -> Expr {
    if matches!(e, Expr::Column(_) | Expr::Outer(..) | Expr::Dynamic(_)) {
        let at = read.len();
        read.push(e);
        return Expr::Column(at);
    }
    e.map_children(&mut |child| lifted(child, read))
}

/// Whether `e` has no subquery, of an expression or a condition, and
/// invokes no routine nor draws a value, so a call evaluates it alone.
fn evaluable(e: &Expr) -> bool {
    let mut alone = !matches!(e, Expr::Subquery(..) | Expr::Invoked(_) | Expr::NextValue(_));
    if let Expr::Case(whens, _) = e {
        alone = alone && whens.iter().all(|(c, _)| c.subqueries().is_empty());
    }
    if let Expr::Truth(c) = e {
        alone = alone && c.subqueries().is_empty();
    }
    e.for_each_child(&mut |child| alone = alone && evaluable(child));
    alone
}

/// Whether each function `e` calls is deterministic.
fn fixed(e: &Expr) -> bool {
    let mut fixed_here = if let Expr::Call(f, _) = e { f.0.deterministic() } else { true };
    e.for_each_child(&mut |child| fixed_here = fixed_here && fixed(child));
    fixed_here
}

/// The slot `slot`, ERROR if DEFAULT, as the call that gives the value is
/// evaluated only if no DEFAULT is taken.
fn unless(slot: ValueSlot) -> ValueSlot {
    match slot {
        ValueSlot::Default => ValueSlot::Error,
        ValueSlot::Error | ValueSlot::Null => slot,
    }
}

/// Whether `taken`, a `JsonValueTaken`'s call, is `code`.
fn is(taken: &Expr, code: i128) -> Cond {
    Cond::Compare(taken.clone(), CompOp::Eq, Expr::Const(Value::Exact(Decimal::new(code, 0))))
}

/// [§9.48 GR4c iii, GR5] The ON EMPTY branch of VE1 `raw`, cast to the
/// returned type `to` as `cast`. An exception condition of the cast is
/// replaced as `on_error` says, by the null value or ON ERROR's `error`.
fn on_empty_branch(raw: Expr, cast: Expr, (to, on_error): (&DataType, ValueSlot), error: Option<Expr>) -> Expr {
    let replaced = match on_error {
        ValueSlot::Error => return cast,
        ValueSlot::Null => Expr::Const(Value::Null),
        ValueSlot::Default => error.unwrap_or(Expr::Const(Value::Null)),
    };
    let fails = Expr::Call(ScalarRef(Arc::new(JsonCastFails::new(to.clone()))), vec![raw]);
    Expr::Case(vec![(Cond::Value(fails), replaced)].into(), Box::new(cast))
}

#[cfg(test)]
mod tests;
