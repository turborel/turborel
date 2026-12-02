//! \[DESIGN\] (RULES.md D1510) A part made ready to be sent. Each operand
//! a hash join, a LEFT join or a semi join of its pipeline builds is read
//! once by the asking node, and the part is sent with the rows read in its
//! place, a `VALUES` of them (`broadcast`). The asking node builds its own
//! table of the same rows, so every member's probe of a row matches the
//! same rows, whatever its own copy of the tables would give. The built
//! operands are listed in a fixed order (`built`). That is from the top of
//! the pipeline down, a join's before those of its probing side, and an
//! append's left operand's before its right's. A filter's quiet subqueries
//! are made the constants they settle to before the part is written
//! (`settled`), as the pipeline makes them (RULES.md D1132), and so is a
//! lateral step's list of rows of constant expressions (RULES.md D1605).

use std::sync::Arc;

use super::plan::deeper;
use crate::error::Result;
use crate::exec::Db;
use crate::logical::Expr;
use crate::physical::{Counted, Plan, SemiJoin};
use crate::storage::Row;
use crate::txn::TxId;

/// What a `VALUES` broadcast in place of a built operand says it is.
const BROADCAST: &str = "a built operand's rows";

/// \[DESIGN\] (RULES.md D1510) The operands the pipeline `plan` builds,
/// in their fixed order (as the module's documentation says). Each is
/// read whole before the part is sent.
pub fn built(plan: &Plan) -> Vec<&Plan> {
    let mut out = Vec::new();
    gathered(plan, &mut out, 0);
    out
}

/// Adds the operands `plan` builds to `out`, `depth` below its part's top.
fn gathered<'p>(plan: &'p Plan, out: &mut Vec<&'p Plan>, depth: usize) {
    let Some(deeper) = deeper(depth) else { return };
    if let Some(input) = step_input(plan) {
        gathered(input, out, deeper);
    } else if let Some((left, right)) = joined(plan) {
        out.push(right);
        gathered(left, out, deeper);
    } else if let Plan::Append { left, right, .. } = plan {
        gathered(left, out, deeper);
        gathered(right, out, deeper);
    }
}

/// \[DESIGN\] (RULES.md D1510) `plan`, each operand it builds, in the
/// order `built` gives them, replaced by a `VALUES` of its rows in `rows`.
/// None if `rows` are not as many as its built operands.
pub fn broadcast(plan: &Plan, rows: Vec<Vec<Row>>) -> Option<Plan> {
    let mut each = rows.into_iter();
    let made = replaced(plan, &mut each, 0)?;
    each.next().is_none().then_some(made)
}

/// `plan` with its built operands replaced by the next of `rows`, `depth`
/// below its part's top.
fn replaced(plan: &Plan, rows: &mut std::vec::IntoIter<Vec<Row>>, depth: usize) -> Option<Plan> {
    let deeper = deeper(depth)?;
    if let Some(input) = step_input(plan) {
        return Some(with_input(plan, replaced(input, rows, deeper)?));
    }
    if let Some((left, _)) = joined(plan) {
        let right = values(rows.next()?);
        return Some(with_operands(plan, replaced(left, rows, deeper)?, right));
    }
    if let Plan::Append { left, right, est } = plan {
        let left = Box::new(replaced(left, rows, deeper)?);
        return Some(Plan::Append { left, right: Box::new(replaced(right, rows, deeper)?), est: *est });
    }
    Some(plan.clone())
}

/// The `VALUES` of `rows`.
fn values(rows: Vec<Row>) -> Plan {
    let rows = rows.into_iter().map(|row| row.into_iter().map(Expr::Const).collect()).collect();
    Plan::Values { rows, detail: BROADCAST.to_owned() }
}

/// \[DESIGN\] (RULES.md D1132) `plan`, each filter of its pipeline with
/// its quiet subqueries the constants they settle to in `tx`'s statement
/// executed in `db`, as the pipeline settles them (`exec::settled`).
///
/// # Errors
///
/// What a quiet subquery raises, or running one fails of.
pub fn settled(plan: &Plan, (db, tx): (&Db, TxId)) -> Result<Plan> {
    walked(plan, (db, tx), 0)
}

/// As `settled`, `depth` below its part's top.
fn walked(plan: &Plan, (db, tx): (&Db, TxId), depth: usize) -> Result<Plan> {
    let Some(deeper) = deeper(depth) else { return Ok(plan.clone()) };
    if let Plan::Filter { cond, detail, est, of_read, input } = plan {
        let (cond, input) = (crate::exec::settled(cond, (db, tx))?, Box::new(walked(input, (db, tx), deeper)?));
        return Ok(Plan::Filter { cond, detail: detail.clone(), est: *est, of_read: *of_read, input });
    }
    if let Some(input) = step_input(plan) {
        return Ok(with_input(plan, stepped(plan, input, (db, tx), deeper)?));
    }
    if let Some((left, right)) = joined(plan) {
        return Ok(with_operands(plan, walked(left, (db, tx), deeper)?, right.clone()));
    }
    if let Plan::Append { left, right, est } = plan {
        let left = Box::new(walked(left, (db, tx), deeper)?);
        return Ok(Plan::Append { left, right: Box::new(walked(right, (db, tx), deeper)?), est: *est });
    }
    Ok(plan.clone())
}

/// \[DESIGN\] (RULES.md D1605) `input`, the input of the step `plan`,
/// settled. Of a lateral step, a list of rows of constant expressions, as
/// a batch of query vectors is, is made of their values (`listed`), and
/// so is one counted under it, as EXPLAIN ANALYZE counts it.
fn stepped(plan: &Plan, input: &Plan, (db, tx): (&Db, TxId), deeper: usize) -> Result<Plan> {
    let Plan::Unnest(_) = plan else { return walked(input, (db, tx), deeper) };
    if let Plan::Counted(c) = input {
        return Ok(Plan::Counted(Box::new(Counted { count: Arc::clone(&c.count), input: listed(&c.input, (db, tx), deeper)? })));
    }
    listed(input, (db, tx), deeper)
}

/// \[DESIGN\] (RULES.md D1605) `input`, a lateral step's input, settled.
/// A list of rows of constant expressions is made of their values, each
/// evaluated once here as the part's own split evaluates them
/// (`exec/parallel/pipeline.rs`), so a member needs no function of
/// theirs and no slot of the statement's kept plan.
fn listed(input: &Plan, (db, tx): (&Db, TxId), deeper: usize) -> Result<Plan> {
    let Plan::Values { rows, detail } = input else { return walked(input, (db, tx), deeper) };
    Ok(Plan::Values { rows: crate::exec::constants(rows, (db, tx))?, detail: detail.clone() })
}

/// The input of `plan` if it is a step of a pipeline over one input, a
/// filter, a projection, a counted operator or a lateral step.
fn step_input(plan: &Plan) -> Option<&Plan> {
    if let Plan::Filter { input, .. } | Plan::Project { input, .. } = plan {
        return Some(input);
    }
    // A lateral step, as a filter is (RULES.md D1605).
    if let Plan::Unnest(u) = plan {
        return u.lateral.as_ref().map(|_| &u.input);
    }
    if let Plan::Counted(c) = plan { Some(&c.input) } else { None }
}

/// `plan`, a step of a pipeline (`step_input`), over `input`.
fn with_input(plan: &Plan, input: Plan) -> Plan {
    if let Plan::Filter { cond, detail, est, of_read, .. } = plan {
        return Plan::Filter { cond: cond.clone(), detail: detail.clone(), est: *est, of_read: *of_read, input: Box::new(input) };
    }
    if let Plan::Project { exprs, detail, .. } = plan {
        return Plan::Project { exprs: exprs.clone(), detail: detail.clone(), input: Box::new(input) };
    }
    if let Plan::Counted(c) = plan {
        return Plan::Counted(Box::new(Counted { count: Arc::clone(&c.count), input }));
    }
    if let Plan::Unnest(u) = plan {
        return Plan::Unnest(Box::new(u.with_input(|_| input)));
    }
    plan.clone()
}

/// The probing and the built operand of `plan`, if it is a hash join, an
/// outer join or a semi join.
fn joined(plan: &Plan) -> Option<(&Plan, &Plan)> {
    if let Plan::HashJoin { left, right, .. } | Plan::OuterJoin { left, right, .. } = plan {
        return Some((left, right));
    }
    if let Plan::SemiJoin(s) = plan { Some((&s.left, &s.right)) } else { None }
}

/// `plan`, a join (`joined`), of the operands `left` and `right`.
fn with_operands(plan: &Plan, left: Plan, right: Plan) -> Plan {
    if let Plan::HashJoin { keys, detail, est, .. } = plan {
        return Plan::HashJoin { left: Box::new(left), right: Box::new(right), keys: keys.clone(), detail: detail.clone(), est: *est };
    }
    if let Plan::OuterJoin { kind, keys, cond, widths, detail, est, .. } = plan {
        let (keys, cond, detail) = (keys.clone(), cond.clone(), detail.clone());
        return Plan::OuterJoin {
            kind: *kind,
            left: Box::new(left),
            right: Box::new(right),
            keys,
            cond,
            widths: *widths,
            detail,
            est: *est,
        };
    }
    if let Plan::SemiJoin(s) = plan {
        return Plan::SemiJoin(Box::new(SemiJoin { left, right, ..(**s).clone() }));
    }
    plan.clone()
}
