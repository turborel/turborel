//! [X3.135-1986 §5.10-§5.17; ISO/IEC 9075:1992 §8] Predicates, bound. A
//! comparison of rows, BETWEEN and IN of a value list are bound as the
//! scalar comparisons the standard defines them by [§8.2 GR7, §8.3, §8.4],
//! so the planner sees, and an index can answer, plain comparisons; those
//! with a `<table subquery>` as a comparison with its rows
//! (`Cond::Quantified`); LIKE_REGEX as a BOOLEAN [ISO/IEC 9075-2:2023
//! §8.7], and SIMILAR and IS NORMALIZED so too (`predicates/similar.rs`).

mod similar;

use std::sync::Arc;

use super::collation::like_under;
use super::composite::{grouping_operand, ordering_operand, spread};
use super::expression::dynamic_of;
use super::multisets::equality_operand;
use super::structured::{Need, keyed_columns};
use super::subquery::Use;
use super::{Binder, Scope, rule};
use crate::ast::{Literal, Predicate, RowValue, SearchCondition, Subquery, TruthValue, ValueExpression, ValueSpecification};
use crate::error::{At, Result};
use crate::functions::{LikeRegex, OctetLike, ScalarRef};
use crate::logical::{Cond, Expr, Quantifier, Truth, and_all};
use crate::params::ParameterType;
use crate::value::{CompOp, DataType, Decimal, MAX_BINARY_LENGTH, Value};

/// `cond`, or NOT `cond` if `not`.
pub(super) fn negated(cond: Cond, not: bool) -> Cond {
    if not { Cond::Not(Box::new(cond)) } else { cond }
}

/// The disjunction of `conds`; false if there are none.
fn or_all(conds: Vec<Cond>) -> Cond {
    crate::logical::or_all(conds).unwrap_or(Cond::Const(Truth::False))
}

/// A bound row, its values and their types.
pub(super) type BoundRow = Vec<(Expr, DataType)>;

/// Whether `values` is a `<row subquery>` alone.
fn is_row_subquery(values: &RowValue) -> bool {
    matches!(values.as_slice(), [ValueExpression::Subquery(_)])
}

/// The types of a bound row.
fn types(row: &BoundRow) -> Vec<DataType> {
    row.iter().map(|(_, t)| t.clone()).collect()
}

/// The expressions of a bound row.
fn exprs(row: &[(Expr, DataType)]) -> Vec<Expr> {
    row.iter().map(|(e, _)| e.clone()).collect()
}

/// [ISO/IEC 9075:1992 §8.2 SR1, SR3] Rows of one degree, their
/// corresponding values comparable; `clause` is the rule to cite, its
/// standard named.
fn comparable(x: &[(Expr, DataType)], y: &[DataType], clause: &str) -> Result<()> {
    if x.len() != y.len() {
        return Err(rule(format!("[{clause}] rows of degrees {} and {} are compared", x.len(), y.len())));
    }
    for ((_, a), b) in x.iter().zip(y) {
        if !a.comparable(b) {
            return Err(rule(format!("[{clause}] {a} and {b} are not comparable")));
        }
        // [ISO/IEC 9075-2:2023 §9.13 SR1a] of multisets compared, a
        // multiset element grouping operation.
        equality_operand(a, "the comparison")?;
        equality_operand(b, "the comparison")?;
    }
    Ok(())
}

/// [ISO/IEC 9075-2:2023 §9.14 SR1a to SR1c, SR3] The fields of `x`,
/// compared by `op` in `what`, are operands of an ordering operation, of
/// no type SR3 refuses, unless `op` is = or <>, an equality operation
/// [§9.11].
fn ordered(db: &crate::db::State, x: &[(Expr, DataType)], op: CompOp, what: &str) -> Result<()> {
    if matches!(op, CompOp::Eq | CompOp::Ne) {
        return Ok(());
    }
    x.iter().try_for_each(|(_, t)| ordering_operand(db, t, what))
}

/// `row`, compared with a row of `degree` values. A lone value of a row
/// type is spread into its fields, if that degree is not one [ISO/IEC
/// 9075-2:2023 §7.2, `<row value special case>`].
fn special(row: BoundRow, degree: usize) -> BoundRow {
    match <[(Expr, DataType); 1]>::try_from(row) {
        Ok([lone]) if degree != 1 && matches!(lone.1, DataType::Row(_)) => spread(lone),
        Ok([lone]) => vec![lone],
        Err(row) => row,
    }
}

/// [ISO/IEC 9075:1992 §8.2 GR7] "Rx op Ry", rows of one degree, as scalar
/// comparisons. = holds if all pairs are equal, and <> if one is unequal.
/// < and > hold if the pairs are equal up to one less or greater. <= and >=
/// are the negation of > and <, which [GR7i-l] makes them, in three-valued
/// logic. One pair is "x op y".
fn compare_rows(x: &[Expr], op: CompOp, y: &[Expr]) -> Cond {
    if let ([a], [b]) = (x, y) {
        return Cond::Compare(a.clone(), op, b.clone());
    }
    let pairs = |pair_op| x.iter().zip(y).map(move |(a, b)| Cond::Compare(a.clone(), pair_op, b.clone()));
    match op {
        CompOp::Eq => and_all(pairs(CompOp::Eq).collect()).unwrap_or(Cond::Const(Truth::True)),
        CompOp::Ne => or_all(pairs(CompOp::Ne).collect()),
        CompOp::Lt | CompOp::Gt => {
            let equal: Vec<Cond> = pairs(CompOp::Eq).collect();
            let each = pairs(op).enumerate().map(|(n, decided)| {
                let before = equal.get(..n).unwrap_or_default().iter().cloned();
                and_all(before.chain(std::iter::once(decided)).collect()).unwrap_or(Cond::Const(Truth::True))
            });
            or_all(each.collect())
        }
        CompOp::Le => Cond::Not(Box::new(compare_rows(x, CompOp::Gt, y))),
        CompOp::Ge => Cond::Not(Box::new(compare_rows(x, CompOp::Lt, y))),
    }
}

/// [ISO/IEC 9075-2:2023 §8.15 GR1c iv] "X IS DISTINCT FROM Y", rows of one
/// degree, as their pairs of values. They are distinct if one pair is. A row
/// constructor is never the null value, so GR1a and GR1b are of its
/// values, each pair's own `Cond::Distinct`.
fn distinct_rows(x: &[Expr], y: &[Expr]) -> Cond {
    or_all(x.iter().zip(y).map(|(a, b)| Cond::Distinct(a.clone(), b.clone())).collect())
}

impl Binder<'_> {
    /// [ISO/IEC 9075-2:2023 §8.2, §9.10, §9.14] The pairs of `x` and `y`,
    /// compared by `op`, each of user-defined types compared by its
    /// type's ordering (`Binder::compared_pair`).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if a pair's type has no ordering that compares so.
    fn udt_pairs(&self, (x, y): (BoundRow, BoundRow), op: CompOp) -> Result<(BoundRow, BoundRow)> {
        let need = if matches!(op, CompOp::Eq | CompOp::Ne) { Need::Equality } else { Need::Ordering };
        // A multiset too, whose elements may compare by their keys.
        let user_defined = |t: &DataType| matches!(t, DataType::Structured(_) | DataType::Distinct(_) | DataType::Multiset(_));
        if !x.iter().chain(&y).any(|(_, t)| user_defined(t)) {
            return Ok((x, y));
        }
        let mut pairs = (Vec::with_capacity(x.len()), Vec::with_capacity(y.len()));
        for (a, b) in x.into_iter().zip(y) {
            let (a, b) = self.compared_pair(a, b, need)?;
            pairs.0.push(a);
            pairs.1.push(b);
        }
        Ok(pairs)
    }

    /// [X3.135-1986 §5.11; ISO/IEC 9075:1992 §8.2] the `<comparison
    /// predicate>` "left op right".
    fn comparison(&self, left: &RowValue, op: CompOp, right: &RowValue, scope: Scope<'_>) -> Result<Cond> {
        let (x, y) = self.rows_paired(left, right, scope)?;
        comparable(&x, &y.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>(), "ISO/IEC 9075:1992 §8.2 SR1, SR3")?;
        ordered(self.db, &x, op, "the comparison")?;
        let (x, y) = self.keyed_rows((left, right), &x, &y)?;
        let (x, y) = self.udt_pairs((x, y), op)?;
        Ok(compare_rows(&exprs(&x), op, &exprs(&y)))
    }

    /// [X3.135-1986 §5.10; ISO/IEC 9075:1992 §8.1] a `<predicate>`.
    pub(super) fn predicate(&self, p: &Predicate, scope: Scope<'_>) -> Result<Cond> {
        Ok(match p {
            Predicate::Comparison(left, op, right) => self.comparison(left, *op, right, scope)?,
            // [ISO/IEC 9075-2:2023 §8.15 SR5, §9.11] each field an operand of
            // an equality operation, which an array may be.
            Predicate::Distinct { left, right, not } => {
                let (x, y) = self.rows_paired(left, right, scope)?;
                comparable(&x, &types(&y), "ISO/IEC 9075-2:2023 §8.15 SR1, SR3")?;
                let (x, y) = self.keyed_rows((left, right), &x, &y)?;
                let (x, y) = self.udt_pairs((x, y), CompOp::Eq)?;
                // [SR6] NOT (X IS DISTINCT FROM Y).
                negated(distinct_rows(&exprs(&x), &exprs(&y)), *not)
            }
            Predicate::Between { value, low, high, not } => self.between([value, low, high], *not, scope)?,
            Predicate::Overlaps(left, right) => self.overlaps(left, right, scope)?,
            Predicate::Period(op, left, right) => self.period_predicate(*op, (left, right), scope)?,
            Predicate::InList { value, list, not } => self.in_list(value, list, *not, scope)?,
            // [ISO/IEC 9075:1992 §8.4 SR3, SR4] "R IN S" is "R = ANY S".
            Predicate::InSubquery { value, subquery, not } => {
                negated(self.quantified(value, (CompOp::Eq, Quantifier::Some), subquery, scope)?, *not)
            }
            Predicate::Quantified { value, op, all, subquery } => self.quantified(value, (*op, quantifier(*all)), subquery, scope)?,
            Predicate::Like { value, pattern, escape, not } => self.like([value, pattern], escape.as_deref(), *not, scope)?,
            Predicate::LikeRegex { value, pattern, flag, not } => self.like_regex([value, pattern], flag.as_deref(), *not, scope)?,
            Predicate::Similar { value, pattern, escape, not } => self.similar([value, pattern], escape.as_deref(), *not, scope)?,
            Predicate::Normalized { value, form, not } => self.normalized(value, *form, *not, scope)?,
            // [ISO/IEC 9075-2:2023 §8.23] the BOOLEAN JSON_EXISTS gives.
            Predicate::JsonExists(j) => Cond::Value(self.json_operator(j, scope)?.0),
            Predicate::IsJson(p) => self.is_json(p, scope)?,
            Predicate::Null { value, not } => self.null(value, *not, scope)?,
            Predicate::Member { value, multiset, not } => self.member(value, multiset, *not, scope)?,
            Predicate::Submultiset { value, multiset, not } => self.submultiset(value, multiset, *not, scope)?,
            Predicate::Set { value, not } => self.set_predicate(value, *not, scope)?,
            Predicate::Type { value, types, not } => self.type_predicate_of(value, types, *not, scope)?,
            Predicate::Graph(p) => self.graph_predicate(p)?,
            Predicate::GraphMatch(m) => return Err(super::query::graph_match_misplaced(m)),
            Predicate::Xml { value, syntax, not } => self.xml_predicate(value, *syntax, *not, scope)?,
            Predicate::XmlValid { value, dcs, according: a, not } => self.xml_valid_predicate(value, (*dcs, a.as_deref()), *not, scope)?,
            Predicate::Exists(s) => Cond::Exists(self.subquery(s, scope, Use::Exists)?.0),
            Predicate::Unique { subquery: s, nulls_distinct } => self.unique(s, *nulls_distinct, scope)?,
            Predicate::Match { value, unique, match_type, subquery } => {
                // [ISO/IEC 9075:1992 §17.6 GR5t] a `?` takes its subquery
                // column's type.
                let (s, types) = self.subquery(subquery, scope, Use::Rows)?;
                let x = self.row_as(value, &types, scope)?;
                comparable(&x, &types, "ISO/IEC 9075:1992 §8.10 SR1, SR2")?;
                let (x, keyed) = self.keyed_subquery((value, subquery), (&x, &types), &s)?;
                let (x, keyed) = self.udt_subquery(x, &types, (keyed, Need::Equality)).or_at(subquery.at)?;
                Cond::Match { values: exprs(&x), unique: *unique, match_type: *match_type, subquery: keyed }
            }
        })
    }

    /// [ISO/IEC 9075-2:2023 §8.11] UNIQUE of the subquery `s`, its nulls
    /// distinct if `nulls_distinct`. Each column is an operand of a grouping
    /// operation [§9.12 SR2i]. One of a structured type ordered by MAP is
    /// compared by its key [§9.12].
    fn unique(&self, s: &Subquery, nulls_distinct: bool, scope: Scope<'_>) -> Result<Cond> {
        let (bound, types) = self.subquery(s, scope, Use::Rows)?;
        types.iter().try_for_each(|t| grouping_operand(self.db, t, "UNIQUE")).or_at(s.at)?;
        let keyed = self.keyed_rows_of(s, &types, &bound)?;
        let keyed = Arc::new(crate::logical::Subquery::new(
            keyed_columns(self.context(), keyed.plan.clone(), &types, "UNIQUE").or_at(s.at)?,
            keyed.outer.clone(),
        ));
        Ok(Cond::Unique(keyed, nulls_distinct))
    }

    /// [ISO/IEC 9075:1992 §7.1] A `<row value constructor>`, its values and
    /// their types. A `<row subquery>`, which is written as a `<scalar
    /// subquery>`, gives one value for each of its columns [§7.11].
    pub(super) fn row(&self, values: &RowValue, scope: Scope<'_>) -> Result<Vec<(Expr, DataType)>> {
        if let [ValueExpression::Subquery(s)] = values.as_slice() {
            let (s, types) = self.subquery(s, scope, Use::Rows)?;
            return Ok(types.into_iter().enumerate().map(|(column, t)| (Expr::Subquery(Arc::clone(&s), column), t)).collect());
        }
        values.iter().map(|v| self.value_expression(v, scope)).collect()
    }

    /// [ISO/IEC 9075:1992 §17.6 GR5m] Two rows compared, bound. A `<dynamic
    /// parameter specification>` in one takes the type of the value in the
    /// same place of the other, a row subquery's column's among them. One
    /// in both places takes none \[GR4i\].
    pub(super) fn rows_paired(&self, left: &RowValue, right: &RowValue, scope: Scope<'_>) -> Result<(BoundRow, BoundRow)> {
        if is_row_subquery(right) {
            let y = self.row(right, scope)?;
            return Ok((special(self.row_as(left, &types(&y), scope)?, y.len()), y));
        }
        if is_row_subquery(left) || left.len() != right.len() {
            let x = special(self.row(left, scope)?, right.len());
            let y = special(self.row_as(right, &types(&x), scope)?, x.len());
            return Ok((x, y));
        }
        let (mut x, mut y) = (Vec::new(), Vec::new());
        for (a, b) in left.iter().zip(right) {
            let [p, q] = self.pair((a, b), scope)?;
            x.push(p);
            y.push(q);
        }
        Ok((x, y))
    }

    /// `values`, a row, bound. A `<dynamic parameter specification>` among
    /// them takes the type in the same place of `taken` [§17.6 GR5m, q, t],
    /// a string's widened to the longest (`ParameterType::compared`,
    /// RULES.md D3360).
    pub(super) fn row_as(&self, values: &RowValue, taken: &[DataType], scope: Scope<'_>) -> Result<BoundRow> {
        if is_row_subquery(values) {
            return self.row(values, scope);
        }
        let typed = |(i, v): (usize, &ValueExpression)| match taken.get(i) {
            Some(t) => self.typed(v, ParameterType::compared(t.clone()), scope),
            None => self.value_expression(v, scope),
        };
        values.iter().enumerate().map(typed).collect()
    }

    /// [X3.135-1986 §5.16; ISO/IEC 9075:1992 §8.7] "R op ALL S" or "R op
    /// SOME S". R and the rows of S are of one degree, comparable [SR1-SR3].
    fn quantified(&self, value: &RowValue, (op, quantifier): (CompOp, Quantifier), s: &Subquery, scope: Scope<'_>) -> Result<Cond> {
        // [§17.6 GR5q, t] a `?` takes its subquery column's type.
        let (bound, types) = self.subquery(s, scope, Use::Rows)?;
        let x = special(self.row_as(value, &types, scope)?, types.len());
        comparable(&x, &types, "ISO/IEC 9075:1992 §8.7 SR1, SR2").or_at(s.at)?;
        ordered(self.db, &x, op, "the quantified comparison").or_at(s.at)?;
        let (x, keyed) = self.keyed_subquery((value, s), (&x, &types), &bound)?;
        let need = if matches!(op, CompOp::Eq | CompOp::Ne) { Need::Equality } else { Need::Ordering };
        let (x, keyed) = self.udt_subquery(x, &types, (keyed, need)).or_at(s.at)?;
        Ok(Cond::Quantified(exprs(&x), op, quantifier, keyed))
    }

    /// [ISO/IEC 9075:1992 §8.3] "X BETWEEN Y AND Z" is "X >= Y AND X <= Z";
    /// "X NOT BETWEEN Y AND Z" is "NOT (X BETWEEN Y AND Z)", of rows of one
    /// degree, comparable.
    pub(super) fn between(&self, rows: [&RowValue; 3], not: bool, scope: Scope<'_>) -> Result<Cond> {
        let [value, low, high] = rows;
        let (x, y, z) = self.between_rows([value, low, high], scope)?;
        for other in [&y, &z] {
            comparable(&x, &other.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>(), "ISO/IEC 9075:1992 §8.3")?;
        }
        ordered(self.db, &x, CompOp::Ge, "BETWEEN")?;
        let (from, y) = self.keyed_rows((value, low), &x, &y)?;
        let (to, z) = self.keyed_rows((value, high), &x, &z)?;
        let (from, y) = self.udt_pairs((from, y), CompOp::Ge)?;
        let (to, z) = self.udt_pairs((to, z), CompOp::Le)?;
        let at_least = compare_rows(&exprs(&from), CompOp::Ge, &exprs(&y));
        let at_most = compare_rows(&exprs(&to), CompOp::Le, &exprs(&z));
        Ok(negated(Cond::And(Box::new(at_least), Box::new(at_most)), not))
    }

    /// [ISO/IEC 9075:1992 §17.6 GR5m] The rows of "X BETWEEN Y AND Z",
    /// bound. A `<dynamic parameter specification>` in Y or Z takes the
    /// type of X's value in its place, and one in X the type of Y's. One in
    /// X and in Y or Z takes none \[GR4i\].
    fn between_rows(&self, [value, low, high]: [&RowValue; 3], scope: Scope<'_>) -> Result<(BoundRow, BoundRow, BoundRow)> {
        let same = !is_row_subquery(value) && value.len() == low.len() && value.len() == high.len();
        if !same {
            let bound = special(self.row(value, scope)?, low.len().max(high.len()));
            let (from, to) = (self.row_as(low, &types(&bound), scope)?, self.row_as(high, &types(&bound), scope)?);
            return Ok((bound.clone(), special(from, bound.len()), special(to, bound.len())));
        }
        let (mut values, mut lows, mut highs) = (Vec::new(), Vec::new(), Vec::new());
        for ((a, b), c) in value.iter().zip(low).zip(high) {
            let by_low = dynamic_of(a).is_some() && dynamic_of(b).is_none() && dynamic_of(c).is_none();
            let (tested, from) = if by_low {
                let from = self.value_expression(b, scope)?;
                (self.typed(a, ParameterType::compared(from.1.clone()), scope)?, from)
            } else {
                let tested = self.value_expression(a, scope)?;
                let from = self.typed(b, ParameterType::compared(tested.1.clone()), scope)?;
                (tested, from)
            };
            highs.push(self.typed(c, ParameterType::compared(tested.1.clone()), scope)?);
            values.push(tested);
            lows.push(from);
        }
        Ok((values, lows, highs))
    }

    /// [ISO/IEC 9075:1992 §8.4] "x IN (v1, v2, ...)" is "x = ANY (VALUES v1,
    /// v2, ...)" [SR1, SR4]. It is true if x equals one, false if it equals
    /// none, else unknown [§8.7 GR], which is "x = v1 OR x = v2 OR ..." by the
    /// truth table of OR [X3.135-1986 §5.18 GR2]. "x NOT IN S" is "NOT (x IN
    /// S)" [SR3].
    pub(super) fn in_list(&self, value: &RowValue, list: &[ValueExpression], not: bool, scope: Scope<'_>) -> Result<Cond> {
        // [§17.6 GR5r] a `?` takes the type D of the row, or if that is one,
        // of the first value of the list; that one too, none [GR4k].
        let lone = value.first().filter(|v| value.len() == 1 && dynamic_of(v).is_some());
        let x = match (lone, list.first().filter(|v| dynamic_of(v).is_none())) {
            (Some(v), Some(first)) => {
                let (_, d) = self.value_expression(first, scope)?;
                vec![self.typed(v, ParameterType::compared(d), scope)?]
            }
            (Some(_), None) | (None, _) => self.row(value, scope)?,
        };
        let d = match x.as_slice() {
            [(_, t)] => Some(t.clone()),
            _ => None,
        };
        let mut any = Vec::new();
        for v in list {
            let (e, t) = match &d {
                Some(d) => self.typed(v, ParameterType::compared(d.clone()), scope)?,
                None => self.value_expression(v, scope)?,
            };
            let other = special(vec![(e, t)], x.len());
            comparable(&x, &types(&other), "ISO/IEC 9075:1992 §8.4 SR1, SR4; §8.7 SR1, SR2")?;
            let (keyed, other) = self.keyed_rows((value, std::slice::from_ref(v)), &x, &other)?;
            let (keyed, other) = self.udt_pairs((keyed, other), CompOp::Eq)?;
            any.push(compare_rows(&exprs(&keyed), CompOp::Eq, &exprs(&other)));
        }
        Ok(negated(or_all(any), not))
    }

    /// [ISO/IEC 9075-2:2023 §8.5 SR2, GR4] `<octet like predicate>`. It
    /// takes the match value `matched`, of type `t`, and the `<octet
    /// pattern>` and `<escape octet>`, binary strings, a `?` among them
    /// BINARY VARYING. It gives one if they match, compared to 1
    /// (`functions/octet_like.rs`).
    fn octet_like(&self, (matched, t): (Expr, DataType), rest: [Option<&ValueExpression>; 2], scope: Scope<'_>) -> Result<Cond> {
        let mut bound = vec![matched];
        for (what, v) in ["<octet pattern>", "<escape octet>"].into_iter().zip(rest) {
            let Some(v) = v else { continue };
            let (e, u) = self.typed(v, ParameterType::Of(DataType::VarBinary { length: MAX_BINARY_LENGTH }), scope)?;
            if !u.is_binary() {
                return Err(rule(format!("[ISO/IEC 9075-2:2023 §8.5 SR2] the {what} of LIKE of {t} is a binary string, not {u}")));
            }
            bound.push(e);
        }
        let call = Expr::Call(ScalarRef(Arc::new(OctetLike)), bound);
        Ok(Cond::Compare(call, CompOp::Eq, Expr::Const(Value::Exact(Decimal::new(1, 0)))))
    }

    /// [ISO/IEC 9075:1992 §8.5] `<like predicate>`. Its `<match value>`,
    /// `<pattern>` and `<escape character>` are character strings [SR1]. Of
    /// a binary match value, it is an `<octet like predicate>`.
    pub(super) fn like(
        &self,
        [value, pattern]: [&ValueExpression; 2],
        escape: Option<&ValueExpression>,
        not: bool,
        scope: Scope<'_>,
    ) -> Result<Cond> {
        // [§17.6 GR5s] a `?` is CHARACTER VARYING.
        let (first, t) = self.typed(value, ParameterType::Varying, scope)?;
        if t.is_binary() {
            return self.octet_like((first, t), [Some(pattern), escape], scope).map(|c| negated(c, not));
        }
        if !t.is_character() {
            return Err(rule(format!("[ISO/IEC 9075:1992 §8.5 SR1] the <match value> of LIKE is a character string, not {t}")));
        }
        let mut bound = vec![first];
        for (what, v) in [("<pattern>", Some(pattern)), ("<escape character>", escape)] {
            let Some(v) = v else { continue };
            let (e, u) = self.typed(v, ParameterType::Varying, scope)?;
            if !u.is_character() {
                return Err(rule(format!("[ISO/IEC 9075:1992 §8.5 SR1] the {what} of LIKE is a character string, not {u}")));
            }
            bound.push(e);
        }
        // [ISO/IEC 9075-2:2023 §8.5] under the operands' collation.
        let operands = [Some(value), Some(pattern), escape].into_iter().flatten().map(|v| self.derived(v)).collect::<Result<Vec<_>>>()?;
        let collation = self.collation_of(&operands)?;
        if bound.len() < 2 {
            return Err(rule("[ISO/IEC 9075:1992 §8.5 Format] LIKE has a match value and a pattern"));
        }
        if let Some(c) = collation {
            return Ok(negated(like_under(bound, &c), not));
        }
        let mut bound = bound.into_iter();
        let (Some(matched), Some(against)) = (bound.next(), bound.next()) else {
            return Err(rule("[ISO/IEC 9075:1992 §8.5 Format] LIKE has a match value and a pattern"));
        };
        Ok(negated(Cond::Like(matched, against, bound.next()), not))
    }

    /// [ISO/IEC 9075-2:2023 §8.7] "CVE LIKE_REGEX PAT FLAG FL", the flag
    /// the empty string if none is written [SR2], judged as the BOOLEAN
    /// `LikeRegex` gives; with NOT, "NOT (CVE LIKE_REGEX PAT FLAG FL)"
    /// [SR3]. Matching takes no account of collations [F&O 3.1 §5.6.3].
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if an operand is no character string [SR1].
    fn like_regex(
        &self,
        [value, pattern]: [&ValueExpression; 2],
        flag: Option<&ValueExpression>,
        not: bool,
        scope: Scope<'_>,
    ) -> Result<Cond> {
        let implicit = ValueExpression::Value(ValueSpecification::Literal(Literal::Character(String::new())));
        let operands = [value.clone(), pattern.clone(), flag.unwrap_or(&implicit).clone()];
        let f = ScalarRef(Arc::new(LikeRegex::default()));
        let (exprs, types) = self.arguments(&*f.0, &operands, scope)?;
        f.0.return_type(&types)?;
        Ok(negated(Cond::Value(Expr::Call(f, exprs)), not))
    }

    /// [ISO/IEC 9075:1992 §8.6] "R IS NULL" holds if all of R is null [GR2], and "R IS
    /// NOT NULL" if none of it is [GR3], which for a row of more than one value
    /// is not "NOT (R IS NULL)".
    fn null(&self, value: &RowValue, not: bool, scope: Scope<'_>) -> Result<Cond> {
        let each: Vec<Cond> = self.row(value, scope)?.into_iter().map(|(e, _)| Cond::IsNull(e, not)).collect();
        and_all(each).ok_or_else(|| rule("[ISO/IEC 9075:1992 §8.6] IS NULL tests a value"))
    }
}

impl Binder<'_> {
    /// [X3.135-1986 §5.18] `<search condition>`
    ///
    /// \[DESIGN\] Each arm here is one call, so the frame a chain of AND
    /// or OR recurs through holds no arm's locals (RULES.md R-CF-6). Of a
    /// trigger's definition, the columns it references are counted
    /// [ISO/IEC 9075-11:2006 draft §6.54 Description 1a].
    pub(super) fn search_condition(&self, c: &SearchCondition, scope: Scope<'_>) -> Result<Cond> {
        if self.counting == Some(super::Counting::Trigger) && !self.counted.get() {
            return self.counted(|| self.search_condition(c, scope));
        }
        match c {
            SearchCondition::Or(a, b) => self.connected(a, b, scope).map(|(x, y)| Cond::Or(x, y)),
            SearchCondition::And(a, b) => self.connected(a, b, scope).map(|(x, y)| Cond::And(x, y)),
            SearchCondition::Not(a) => self.negated(a, scope),
            SearchCondition::Is(a, value, not) => self.tested(a, *value, *not, scope),
            SearchCondition::Predicate(p, at) => self.predicate(p, scope).or_at(*at),
            SearchCondition::Predicand(v, at) => self.predicand(v, scope).or_at(*at),
        }
    }

    /// The two operands of AND or OR, bound.
    fn connected(&self, a: &SearchCondition, b: &SearchCondition, scope: Scope<'_>) -> Result<(Box<Cond>, Box<Cond>)> {
        let a = Box::new(self.search_condition(a, scope)?);
        Ok((a, Box::new(self.search_condition(b, scope)?)))
    }

    /// NOT `a`.
    fn negated(&self, a: &SearchCondition, scope: Scope<'_>) -> Result<Cond> {
        Ok(Cond::Not(Box::new(self.search_condition(a, scope)?)))
    }

    /// [ISO/IEC 9075:1992 §8.12] `a` IS \[NOT\] TRUE, FALSE or UNKNOWN.
    fn tested(&self, a: &SearchCondition, value: TruthValue, not: bool, scope: Scope<'_>) -> Result<Cond> {
        let truth = match value {
            TruthValue::True => Truth::True,
            TruthValue::False => Truth::False,
            TruthValue::Unknown => Truth::Unknown,
        };
        Ok(Cond::Is(Box::new(self.search_condition(a, scope)?), truth, not))
    }

    /// [ISO/IEC 9075-2:2023 §6.46 SR3] A `<boolean predicand>` as a
    /// condition, a value of type BOOLEAN. A truth value written as one is
    /// given back as its condition.
    pub(super) fn predicand(&self, v: &ValueExpression, scope: Scope<'_>) -> Result<Cond> {
        let (e, t) = self.value_expression(v, scope)?;
        if t != DataType::Boolean {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §6.46 SR3] a <boolean predicand> is of type BOOLEAN (found {t})")));
        }
        let Expr::Truth(c) = e else { return Ok(Cond::Value(e)) };
        Ok(*c)
    }
}

/// The quantifier of ALL if `all`, else of SOME or ANY.
fn quantifier(all: bool) -> Quantifier {
    if all { Quantifier::All } else { Quantifier::Some }
}
