//! \[DESIGN\] Conditions moved into the operands of outer joins [ISO/IEC
//! 9075:1992 §7.5 GR1c, GR2-GR5]. A WHERE conjunct moves into the operand
//! the join preserves, and an ON conjunct into the operand that supplies
//! nulls. An outer join whose null rows the WHERE clause rejects is made
//! the join it is then.

mod rejecting;
mod within;

use super::{Rule, RuleContext, wrap};
use crate::exec::{NoSubqueries, eval_cond};
use crate::logical::{Cond, LogicalPlan, OuterJoin, Truth, cond_columns, map_cond_columns, split_and};
use crate::value::Value;

/// See [`super::CONSTANT_FOLDING`].
pub const PUSH_FILTER_INTO_OUTER_JOIN: &str = "push_filter_into_outer_join";

/// Moves conditions into the operands of an outer join, where they keep the
/// same rows. A preserved operand's rows that match none are kept, with
/// nulls [ISO/IEC 9075:1992 §7.5 GR5].
///
/// * A WHERE conjunct over the preserved operand's columns alone, of a LEFT
///   or RIGHT join, keeps the rows of the join made from rows of that
///   operand it keeps. Those are the same, filtered first.
/// * A WHERE conjunct over the other operand's columns alone that is not
///   true when they are null keeps none of the rows a preserved operand
///   gives with nulls. The join is then the inner join, or, of a FULL join,
///   the outer join preserving the other operand. That conjunct is evaluated
///   here once, on nulls. So does a conjunct over both operands' columns
///   that is never true while the other's are null, whatever the
///   preserved operand's are, as a comparison of a column of each is
///   (`outer/rejecting.rs`, RULES.md D1061), and so where the join is an
///   operand of the product the WHERE filters (`outer/within.rs`).
/// * An ON conjunct of a LEFT or RIGHT join over the columns of the operand
///   that supplies nulls alone moves into it. A row of that operand it is
///   not true of matches no row, as if it were not there.
///
/// A condition that can raise an error moves as any. Moved, it is
/// evaluated on other rows, but on every row the join gives, and an error
/// of another row is of a row the statement leaves out (RULES.md D15). An
/// ON conjunct of the preserved operand's columns alone stays, as its
/// operand's rows are all kept and no filter of them is its.
pub struct PushFilterIntoOuterJoin;

impl Rule for PushFilterIntoOuterJoin {
    fn name(&self) -> &'static str {
        PUSH_FILTER_INTO_OUTER_JOIN
    }
    fn apply(&self, plan: &LogicalPlan, _ctx: &RuleContext<'_>) -> Option<LogicalPlan> {
        match plan {
            LogicalPlan::Filter { cond, input } => {
                if !matches!(**input, LogicalPlan::OuterJoin { .. } | LogicalPlan::Product { .. }) {
                    return None;
                }
                let LogicalPlan::OuterJoin { kind, cond: on, left, right } = &**input else {
                    // An outer join that is an operand of the product filtered (`within.rs`).
                    let mut conjuncts = Vec::new();
                    split_and(cond.clone(), &mut conjuncts);
                    let made = within::made(&conjuncts, input, (0, 0))?;
                    return Some(LogicalPlan::Filter { cond: cond.clone(), input: Box::new(made) });
                };
                let join = Join { kind: *kind, on, left, right };
                join.simplified(cond).or_else(|| join.preserved_pushed(cond))
            }
            LogicalPlan::OuterJoin { kind, cond: on, left, right } => Join { kind: *kind, on, left, right }.on_pushed(),
            LogicalPlan::Scan { .. }
            | LogicalPlan::Product { .. }
            | LogicalPlan::SemiJoin { .. }
            | LogicalPlan::MarkJoin(_)
            | LogicalPlan::Aggregate { .. }
            | LogicalPlan::Project { .. }
            | LogicalPlan::Distinct { .. }
            | LogicalPlan::SetOp { .. }
            | LogicalPlan::Values { .. }
            | LogicalPlan::System { .. }
            | LogicalPlan::Sort { .. }
            | LogicalPlan::Limit { .. }
            | LogicalPlan::Recursive { .. }
            | LogicalPlan::Unnest(..)
            | LogicalPlan::Window(..)
            | LogicalPlan::Recognize(..)
            | LogicalPlan::Polymorphic(..)
            | LogicalPlan::WorkTable { .. }
            | LogicalPlan::Transition { .. } => None,
        }
    }
}

/// The parts of an outer join.
struct Join<'a> {
    kind: OuterJoin,
    on: &'a Cond,
    left: &'a LogicalPlan,
    right: &'a LogicalPlan,
}

/// An operand of a join.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// The operand whose columns `c` uses alone, the first `width` being the
/// left's; none if it uses both's, or none.
fn side(c: &Cond, width: usize) -> Option<Side> {
    let mut columns = Vec::new();
    cond_columns(c, &mut columns);
    if columns.is_empty() {
        None
    } else if columns.iter().all(|&i| i < width) {
        Some(Side::Left)
    } else if columns.iter().all(|&i| i >= width) {
        Some(Side::Right)
    } else {
        None
    }
}

/// Whether `c`, over the columns of one operand alone, is not true when
/// they are null. It is false or unknown, evaluated here on a row of nulls. One
/// whose evaluation fails, or needs a subquery, is not known to be.
fn rejects_nulls(c: &Cond, width: usize) -> bool {
    let nulls = vec![Value::Null; width];
    matches!(eval_cond(c, &nulls, &NoSubqueries), Ok(Truth::False | Truth::Unknown))
}

/// The join an outer join of `kind` on `on` is of its operands once the
/// rows it gives nulls for its left operand, or for its right, as
/// `rejected` says of each, are known to be kept by no WHERE conjunct. It
/// is an outer join of the kind left, or the inner join, the filter over
/// their product. None if neither is known, so it is as it was.
fn remade(kind: OuterJoin, rejected: (bool, bool), on: Cond, (left, right): (Box<LogicalPlan>, Box<LogicalPlan>)) -> Option<LogicalPlan> {
    let (no_left_nulls, no_right_nulls) = rejected;
    if !no_left_nulls && !no_right_nulls {
        return None;
    }
    let keeps_left = kind.keeps_left() && !no_right_nulls;
    let keeps_right = kind.keeps_right() && !no_left_nulls;
    let kept = match (keeps_left, keeps_right) {
        (true, true) => OuterJoin::Full,
        (true, false) => OuterJoin::Left,
        (false, true) => OuterJoin::Right,
        (false, false) => return Some(LogicalPlan::Filter { cond: on, input: Box::new(LogicalPlan::Product { left, right }) }),
    };
    Some(LogicalPlan::OuterJoin { kind: kept, cond: on, left, right })
}

impl Join<'_> {
    fn width(&self) -> usize {
        self.left.width()
    }

    /// The join `kind` of these operands. It is an outer join on `on`, or,
    /// for none, the inner join, the filter over their product.
    fn of(&self, kind: Option<OuterJoin>, left: LogicalPlan, right: LogicalPlan) -> LogicalPlan {
        let (on, left, right) = (self.on.clone(), Box::new(left), Box::new(right));
        match kind {
            Some(kind) => LogicalPlan::OuterJoin { kind, cond: on, left, right },
            None => LogicalPlan::Filter { cond: on, input: Box::new(LogicalPlan::Product { left, right }) },
        }
    }

    /// The join `cond` filters, made the join it is if a conjunct over one
    /// operand's columns rejects the nulls that operand is given by the
    /// other's preservation; `None` if none does.
    fn simplified(&self, cond: &Cond) -> Option<LogicalPlan> {
        let mut conjuncts = Vec::new();
        split_and(cond.clone(), &mut conjuncts);
        let width = self.left.width().saturating_add(self.right.width());
        let lw = self.width();
        // A conjunct of one operand's columns is evaluated on nulls; one of
        // both's is bounded, the other operand's values not known
        // (`rejecting.rs`).
        let bounded = |c: &Cond, s: Side| rejecting::never_true(c, &|column| (column < lw) == (s == Side::Left));
        let rejected = |s: Side| conjuncts.iter().any(|c| (side(c, lw) == Some(s) && rejects_nulls(c, width)) || bounded(c, s));
        // LEFT and FULL give the right operand nulls, RIGHT and FULL the left.
        let (left_nulls, right_nulls) = (self.kind.keeps_right(), self.kind.keeps_left());
        let (no_left_nulls, no_right_nulls) = (left_nulls && rejected(Side::Left), right_nulls && rejected(Side::Right));
        let operands = (Box::new(self.left.clone()), Box::new(self.right.clone()));
        Some(wrap(remade(self.kind, (no_left_nulls, no_right_nulls), self.on.clone(), operands)?, conjuncts))
    }

    /// The join `cond` filters, its conjuncts over the preserved operand's
    /// columns alone, of a LEFT or RIGHT join, moved into that operand;
    /// `None` if there are none.
    fn preserved_pushed(&self, cond: &Cond) -> Option<LogicalPlan> {
        let preserved = match self.kind {
            OuterJoin::Left => Side::Left,
            OuterJoin::Right => Side::Right,
            OuterJoin::Full => return None,
        };
        let mut conjuncts = Vec::new();
        split_and(cond.clone(), &mut conjuncts);
        let (moved, kept): (Vec<Cond>, Vec<Cond>) = conjuncts.into_iter().partition(|c| side(c, self.width()) == Some(preserved));
        if moved.is_empty() {
            return None;
        }
        let join = self.with_moved(preserved, moved);
        Some(wrap(join, kept))
    }

    /// The join, its ON conjuncts over the columns of the operand a LEFT or
    /// RIGHT join gives nulls alone moved into that operand; `None` if there
    /// are none.
    fn on_pushed(&self) -> Option<LogicalPlan> {
        let nulls = match self.kind {
            OuterJoin::Left => Side::Right,
            OuterJoin::Right => Side::Left,
            OuterJoin::Full => return None,
        };
        let mut conjuncts = Vec::new();
        split_and(self.on.clone(), &mut conjuncts);
        let (moved, kept): (Vec<Cond>, Vec<Cond>) = conjuncts.into_iter().partition(|c| side(c, self.width()) == Some(nulls));
        if moved.is_empty() {
            return None;
        }
        // No conjunct left is a condition always true.
        let on = crate::logical::and_all(kept).unwrap_or(Cond::Const(Truth::True));
        Some(Join { on: &on, ..*self }.with_moved(nulls, moved))
    }

    /// The join, `moved`, conditions over `side`'s columns, applied to that
    /// operand first.
    fn with_moved(&self, side: Side, moved: Vec<Cond>) -> LogicalPlan {
        let width = self.width();
        let (left, right) = match side {
            Side::Left => (wrap(self.left.clone(), moved), self.right.clone()),
            Side::Right => {
                let shifted = moved.into_iter().map(|c| map_cond_columns(c, &|i| i.saturating_sub(width))).collect();
                (self.left.clone(), wrap(self.right.clone(), shifted))
            }
        };
        self.of(Some(self.kind), left, right)
    }
}
