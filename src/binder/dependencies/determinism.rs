//! [ISO/IEC 9075-2:2023 §9.16 SR1, §4.26.15] Which bound expressions,
//! conditions and subqueries contain no potential source of
//! non-determinism, so that a column computed of one is determined by the
//! columns it reads [§4.26.15], a column compared with one by them
//! [§4.26.12 note 69], and an outer join's condition adds what it adds
//! [§4.26.7] (RULES.md D1447).
//!
//! An expression is judged by what it is made of. A function call is
//! deterministic as its function says (RULES.md D133), a routine's
//! invocation as its routine is declared [SR1am], and NEXT VALUE FOR,
//! which draws, is not [SR1e]. A parameter and an outer reference are one
//! value in each evaluation. The binder makes a constant of the
//! statement's instant [SR1j] and of CURRENT_USER and the other values of
//! the SQL-session [SR1a], so they are one value in every row of a
//! result, as what depends on the SQL-session's time zone is too.
//!
//! A subquery is deterministic if its outer expressions are and its plan
//! holds none of the potential sources a plan shows, at any node and in
//! the subqueries nested in it. Those are a window function ROW_NUMBER,
//! FIRST_VALUE, LAST_VALUE, NTH_VALUE, NTILE, LEAD or LAG, one of a ROWS
//! frame [SR1c], and one of a row pattern [SR1aa]; OFFSET [SR1ad] and
//! FETCH FIRST [SR1ae]; ANY_VALUE, ARRAY_AGG, which an `<array value
//! constructor by query>` is made of, and LISTAGG [SR1ap, SR1l, SR1ar,
//! SR1as]; MIN and MAX, and COLLECT, FUSION and INTERSECTION, of values
//! based on a character string, a user-defined type or a datetime with
//! time zone [SR1ao, SR1o, SR1aq]; a grouping column of such a type
//! [SR1ac]; DISTINCT [SR1ab], and UNION but UNION ALL, EXCEPT and
//! INTERSECT [SR1ag], of a column of one; row pattern recognition
//! [SR1x]; a polymorphic table function [SR1an]; JSON_TABLE [SR1u]. A
//! column functionally dependent on the grouping columns is kept as
//! ANY_VALUE keeps a value (`functions/any_value.rs`), so it is judged as
//! ANY_VALUE is, of any type [SR1ac, SR1ap]. A view and a WITH query are
//! bound into the plan as their queries, so a source in one is found
//! there [SR1p, SR1q].
//!
//! What the walk cannot judge is taken as possibly non-deterministic and
//! determines nothing, never the other way. So is a column whose declared
//! type the plan does not show where a type is asked, a system table,
//! whose rows are made as the statement runs, a recursive query (IA204),
//! a transition table and the data change delta table it holds [SR1r],
//! GRAPH_TABLE, and a judgment past `MAX_JUDGED_DEPTH` levels (RULES.md
//! R-CF-6).

use crate::binder::expression::possibly_nondeterministic;
use crate::catalog::Catalog;
use crate::functions::{COLLECT, FUSION, INTERSECTION};
use crate::lexer::kw;
use crate::logical::{
    AggCall, Cond, Expr, LogicalPlan, MAX_JUDGED_DEPTH, SetOp, Subquery, Units, Window, WindowCall, WindowKind, plan_column_type,
};
use crate::value::DataType;

/// What a judgment reads beside what it judges, and how deep it is.
#[derive(Clone, Copy)]
struct Judge<'a> {
    /// The catalog, of the declared types of base tables' columns.
    catalog: &'a dyn Catalog,
    /// The expressions, conditions and plans it is within.
    depth: usize,
}

impl<'a> Judge<'a> {
    /// The judgment one level deeper; none past `MAX_JUDGED_DEPTH`, where
    /// what is judged is taken as possibly non-deterministic.
    fn deeper(self) -> Option<Judge<'a>> {
        (self.depth < MAX_JUDGED_DEPTH).then(|| Judge { depth: self.depth.saturating_add(1), ..self })
    }
}

/// Whether `e` contains no potential source of non-determinism the
/// module finds, the types of base tables' columns read of `catalog`.
pub(in crate::binder) fn deterministic(e: &Expr, catalog: &dyn Catalog) -> bool {
    expr(e, Judge { catalog, depth: 0 })
}

/// Whether the condition `c` contains no potential source of
/// non-determinism the module finds.
pub(super) fn deterministic_cond(c: &Cond, catalog: &dyn Catalog) -> bool {
    cond(c, Judge { catalog, depth: 0 })
}

/// `deterministic` of `e`, within `j`.
fn expr(e: &Expr, j: Judge<'_>) -> bool {
    let Some(j) = j.deeper() else { return false };
    match e {
        Expr::Column(_) | Expr::Const(_) | Expr::Outer(..) | Expr::Dynamic(_) => true,
        Expr::Neg(a) | Expr::Cast(a, _) | Expr::Domain(a, _) | Expr::SortKey(a, _) | Expr::Warned(a, _) => expr(a, j),
        Expr::Arith(a, _, b) => expr(a, j) && expr(b, j),
        Expr::Call(f, args) => f.0.deterministic() && args.iter().all(|a| expr(a, j)),
        Expr::Case(arms, other) => arms.iter().all(|(c, v)| cond(c, j) && expr(v, j)) && expr(other, j),
        Expr::Truth(c) => cond(c, j),
        Expr::Subquery(s, _) => subquery(s, j),
        Expr::NextValue(_) => false,
        // [§9.16 GR1] a deterministic routine's value is the one of the
        // same arguments.
        Expr::Invoked(i) => i.deterministic && i.args.iter().all(|a| expr(a, j)),
    }
}

/// `deterministic_cond` of `c`, within `j`.
fn cond(c: &Cond, j: Judge<'_>) -> bool {
    let Some(j) = j.deeper() else { return false };
    let all = |values: &[Expr]| values.iter().all(|v| expr(v, j));
    match c {
        Cond::Const(_) => true,
        Cond::Or(a, b) | Cond::And(a, b) => cond(a, j) && cond(b, j),
        Cond::Not(a) | Cond::Is(a, ..) => cond(a, j),
        Cond::Compare(a, _, b) | Cond::Distinct(a, b) => expr(a, j) && expr(b, j),
        Cond::IsNull(a, _) | Cond::Value(a) | Cond::In(a, _) => expr(a, j),
        Cond::Like(a, b, escape) => expr(a, j) && expr(b, j) && escape.as_ref().is_none_or(|e| expr(e, j)),
        Cond::Exists(s) | Cond::Unique(s, _) => subquery(s, j),
        Cond::Quantified(values, _, _, s) | Cond::Match { values, subquery: s, .. } => all(values) && subquery(s, j),
    }
}

/// [§9.16 SR1] Whether the subquery `s` is deterministic, its outer
/// expressions being so and its plan holding no potential source.
fn subquery(s: &Subquery, j: Judge<'_>) -> bool {
    s.outer.iter().all(|e| expr(e, j)) && plan(&s.plan, j)
}

/// Whether no node of `p` is a potential source, nor holds one.
fn plan(p: &LogicalPlan, j: Judge<'_>) -> bool {
    let Some(j) = j.deeper() else { return false };
    node(p, j) && p.inputs().all(|input| plan(input, j))
}

/// Whether the node `p` itself is no potential source, nor its own
/// expressions and conditions hold one, as the module says.
fn node(p: &LogicalPlan, j: Judge<'_>) -> bool {
    let all = |es: &[Expr]| es.iter().all(|e| expr(e, j));
    match p {
        LogicalPlan::Scan { .. } | LogicalPlan::Product { .. } | LogicalPlan::Sort { .. } => true,
        LogicalPlan::Filter { cond: c, .. } | LogicalPlan::OuterJoin { cond: c, .. } | LogicalPlan::SemiJoin { cond: c, .. } => cond(c, j),
        LogicalPlan::MarkJoin(m) => m.conds().all(|c| cond(c, j)),
        LogicalPlan::Project { exprs, .. } => all(exprs),
        LogicalPlan::Values { rows, .. } => rows.iter().all(|row| all(row)),
        // [SR1ac] Of a grouping column of such a type, the group's value is
        // one of its rows' values.
        LogicalPlan::Aggregate { groups, aggs, input, .. } => {
            told_apart(input, groups.iter().copied(), j) && aggs.iter().all(|a| !chooses(a) && a.exprs().into_iter().all(|e| expr(e, j)))
        }
        // [SR1ab] DISTINCT keeps one of rows not distinct.
        LogicalPlan::Distinct { input } => told_apart(input, 0..input.width(), j),
        // [SR1ag] So do UNION, EXCEPT and INTERSECT, but UNION ALL.
        LogicalPlan::SetOp { op, all: every, left, right, .. } => {
            (*op == SetOp::Union && *every) || (told_apart(left, 0..left.width(), j) && told_apart(right, 0..right.width(), j))
        }
        LogicalPlan::Window(w) => window(w, j),
        LogicalPlan::Unnest(u) => {
            let tabled = u.json.is_some() || u.graph.is_some();
            !tabled && all(&u.collections) && u.outer.as_ref().is_none_or(|c| cond(c, j))
        }
        // [SR1ad, SR1ae, SR1x, SR1an] Sources; and what is not judged, as
        // the module says.
        LogicalPlan::Limit { .. }
        | LogicalPlan::Recognize(_)
        | LogicalPlan::Polymorphic(_)
        | LogicalPlan::System { .. }
        | LogicalPlan::Recursive { .. }
        | LogicalPlan::WorkTable { .. }
        | LogicalPlan::Transition { .. } => false,
    }
}

/// Whether each of the columns `columns` of `input` is of a declared type
/// the plan shows and based on none whose values not distinct a choice
/// among them may show apart (`chosen_type`).
fn told_apart(input: &LogicalPlan, mut columns: impl Iterator<Item = usize>, j: Judge<'_>) -> bool {
    columns.all(|c| plan_column_type(input, c, j.catalog).is_some_and(|t| !based_on_chosen(&t)))
}

/// [SR1ap, SR1ar, SR1as, SR1ao, SR1o, SR1aq] Whether the set function `a`
/// chooses among values. ANY_VALUE, ARRAY_AGG and LISTAGG choose of any
/// values, and MIN, MAX, COLLECT, FUSION and INTERSECTION of values based
/// on a type `chosen_type` says, as their result type then is.
fn chooses(a: &AggCall) -> bool {
    let name = a.func.0.name();
    let of_values = [kw::MIN, kw::MAX, COLLECT, FUSION, INTERSECTION].contains(&name);
    possibly_nondeterministic(name).is_some() || (of_values && based_on_chosen(&a.result))
}

/// [SR1c, SR1aa] Whether the window functions of `w` give each row a
/// value its partition and frame fix, and their expressions and
/// conditions are deterministic.
fn window(w: &Window<LogicalPlan>, j: Judge<'_>) -> bool {
    w.calls.iter().all(fixed) && w.exprs().all(|e| expr(e, j)) && w.conds().all(|c| cond(c, j))
}

/// [SR1c, SR1aa] Whether the window function `c` is none of ROW_NUMBER,
/// FIRST_VALUE, LAST_VALUE, NTH_VALUE, NTILE, LEAD and LAG, nor of a ROWS
/// frame or a row pattern, nor a set function that chooses among values.
fn fixed(c: &WindowCall) -> bool {
    let kind = match &c.kind {
        WindowKind::Rank | WindowKind::DenseRank | WindowKind::PercentRank | WindowKind::CumeDist => true,
        WindowKind::Aggregate(a) => !chooses(a),
        WindowKind::RowNumber | WindowKind::Ntile(_) | WindowKind::Offset(_) | WindowKind::Value(_) | WindowKind::Measure(_) => false,
    };
    kind && c.frame.units != Units::Rows && c.frame.matching.is_none()
}

/// [§9.16 SR1ab, SR1ac; §6.7 GR1e] Whether `t` is a character string type,
/// a user-defined type, or a time or timestamp with time zone. Values of
/// it not distinct may yet differ, so which one a choice among them gives
/// is implementation-dependent (UV070).
pub(in crate::binder) fn chosen_type(t: &DataType) -> bool {
    let zoned = matches!(t, DataType::Time { zoned: true, .. } | DataType::Timestamp { zoned: true, .. });
    let user = matches!(t, DataType::Distinct(_) | DataType::Structured(_) | DataType::Extension(_));
    zoned || user || t.is_character()
}

/// [§9.16 SR1f NOTE 379, §4.2] Whether `t` is based on a type `chosen_type`
/// says, as it is if it is one, or a row, array or multiset type of a
/// field or element based on one. A worklist, so no depth bounds it.
fn based_on_chosen(t: &DataType) -> bool {
    let mut work = vec![t];
    while let Some(next) = work.pop() {
        if chosen_type(next) {
            return true;
        }
        if let DataType::Array(a) = next {
            work.push(&a.element);
        } else if let DataType::Multiset(m) = next {
            work.push(&m.element);
        } else if let DataType::Row(r) = next {
            work.extend(r.fields.iter().map(|f| &f.data_type));
        }
    }
    false
}

#[cfg(test)]
mod tests;
