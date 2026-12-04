//! [ISO/IEC 9075:1992 §6.9, §6.10, §7.11, §9.3] CASE, NULLIF and COALESCE,
//! each bound as the searched CASE the standard defines it by. Here too
//! are CAST, scalar subqueries, and the result type of values brought
//! together.

use std::sync::Arc;

use super::expression::dynamic_of;
use super::subquery::Use;
use super::{Binder, Scope, rule};
use crate::ast::{CaseExpression, Passing, Predicate, RowValue, SearchCondition, Subquery, TypeName, ValueExpression, WhenOperand};
use crate::error::Result;
use crate::functions::{ScalarRef, formatted_cast};
use crate::logical::{Cond, DomainChecks, Expr};
use crate::params::ParameterType;
use crate::value::interval::Qualifier;
use crate::value::lob::LobKind;
use crate::value::{CharUnits, CompOp, DOUBLE_PRECISION, DataType, MAX_EXACT_PRECISION, Value};
use crate::value::{Spelled, spelling};

/// [ISO/IEC 9075-2:2023 §9.5 SR3f] Of `types`, one of them BOOLEAN,
/// BOOLEAN if all are.
///
/// # Errors
///
/// SQLCODE -103 if one is not.
fn boolean_set_type(types: &[DataType], clause: &str) -> Result<DataType> {
    if types.iter().any(|t| *t != DataType::Boolean) {
        return Err(rule(format!("[ISO/IEC 9075-2:2023 §9.5 SR3f] {clause}: truth values and other values are brought together")));
    }
    Ok(DataType::Boolean)
}

/// [ISO/IEC 9075:1992 §9.3] The result type of values of `types`. `clause`
/// is the rule to cite.
///
/// - Of character strings it is CHARACTER of the greatest length [SR3a
///   ii], and of binary strings BINARY so [ISO/IEC 9075-2:2023 §9.5
///   SR3b], either VARYING if one is.
/// - Of exact numbers it is exact, of the greatest scale [SR3c], with as
///   many digits before the point as any has, up to `MAX_EXACT_PRECISION`,
///   the implementation-defined precision.
/// - Of other numbers it is approximate, of `DOUBLE_PRECISION` [SR3d].
/// - Of datetimes and intervals it is what `datetime_set_type` and
///   `interval_set_type` give [SR3e, SR3f].
/// - Of truth values it is BOOLEAN [ISO/IEC 9075-2:2023 §9.5 SR3f], and of
///   JSON values JSON [§9.5 SR3k].
///
/// # Errors
///
/// SQLCODE -103 if a character string is among numbers [SR2, SR3a], a
/// binary string among other values, a datetime or interval among
/// values not comparable with it [SR3e, SR3f], a truth value among other
/// values, a JSON value among other values, or a value of a type beyond
/// the standard among values of another type.
pub(super) fn set_type(types: &[DataType], clause: &str) -> Result<DataType> {
    if let Some(t) = apart_set_type(types, clause) {
        return t;
    }
    let characters = types.iter().filter(|t| t.is_character()).count();
    if characters != 0 && characters != types.len() {
        return Err(rule(format!("[ISO/IEC 9075:1992 {clause}, §9.3 SR2, SR3a] character strings and numbers are brought together")));
    }
    let binaries = types.iter().filter(|t| t.is_binary()).count();
    if binaries != 0 && binaries != types.len() {
        return Err(rule(format!("[ISO/IEC 9075-2:2023 §9.5 SR3b] {clause}: binary strings and other values are brought together")));
    }
    // [ISO/IEC 9075-2:2023 §9.5 SR3c ii 1] DECFLOAT, the greatest precision.
    if let Some(precision) = types.iter().filter_map(decfloat_precision).max() {
        return Ok(DataType::DecFloat { precision });
    }
    if let Some(t) = string_set_type(types) {
        return Ok(t);
    }
    Ok(numeric_set_type(types))
}

/// [ISO/IEC 9075-2:2023 §9.5 SR3c] The result type of numbers of `types`.
/// Of exact numbers it is exact, of the greatest digits on each side of
/// the point. Else it is approximate.
fn numeric_set_type(types: &[DataType]) -> DataType {
    if let Some(first) = types.first().filter(|first| types.iter().all(|t| written_alike(t, first))) {
        return first.clone();
    }
    let (mut whole, mut scale, mut exact) = (0_u32, 0_u32, true);
    for t in types {
        match t {
            DataType::Exact { precision, scale: s, .. } => {
                whole = whole.max(precision.saturating_sub(*s));
                scale = scale.max(*s);
            }
            DataType::Approximate { .. } => exact = false,
            DataType::Character { .. }
            | DataType::Varying { .. }
            | DataType::Binary { .. }
            | DataType::VarBinary { .. }
            | DataType::Lob { .. }
            | DataType::DecFloat { .. }
            | DataType::Boolean
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Array(_)
            | DataType::Multiset(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Row(_)
            | DataType::Distinct(_)
            | DataType::Json
            | DataType::Extension(_)
            | DataType::Xml(_) => {}
        }
    }
    let digits = whole.saturating_add(scale).min(MAX_EXACT_PRECISION);
    if exact {
        DataType::Exact { precision: digits, scale, spelled: Spelled::Numeric }
    } else {
        DataType::Approximate { precision: DOUBLE_PRECISION, spelled: Spelled::Float }
    }
}

/// [ISO/IEC 9075-2:2023 §9.5 SR3c ii 2, 3] Whether `t` is the number type
/// `first` is, written with the same name. The precision of the result is
/// implementation-defined (IV159, IV160). Numbers of one type written
/// alike keep it, so a VALUES of one row's INTEGER is INTEGER, as a
/// client told declared types shows it, and not NUMERIC(10,0).
fn written_alike(t: &DataType, first: &DataType) -> bool {
    let numeric = matches!(first, DataType::Exact { .. } | DataType::Approximate { .. });
    numeric && t == first && std::mem::discriminant(&spelling(t)) == std::mem::discriminant(&spelling(first))
}

/// [ISO/IEC 9075:1992 §9.3 SR3a; ISO/IEC 9075-2:2023 §9.5 SR3a iii, SR3b]
/// The result type of `types`, if they are character strings or binary
/// strings, all one or the other. It is of the greatest length, a large
/// object if any is \[SR3a iii 1, SR3b i\], else varying if any is \[SR3a
/// iii 2, SR3b ii\], else fixed \[SR3a iii 3, SR3b iii\]. A character string's
/// length is in octets if all are \[§6.1 SR16\], else in characters, which
/// a length in octets bounds.
fn string_set_type(types: &[DataType]) -> Option<DataType> {
    let first = types.first()?;
    if !first.is_character() && !first.is_binary() {
        return None;
    }
    // The place of each length. The order is fixed, varying, large.
    let (mut length, mut rank, mut octets) = (0_u64, 0_u8, true);
    for t in types {
        let (n, r, units) = match t {
            DataType::Character { length: n, units } => (u64::from(*n), 0, Some(*units)),
            DataType::Varying { length: n, units } => (u64::from(*n), 1, Some(*units)),
            DataType::Binary { length: n } => (u64::from(*n), 0, None),
            DataType::VarBinary { length: n } => (u64::from(*n), 1, None),
            DataType::Lob { length: n, units, kind } => (*n, 2, (*kind == LobKind::Character).then_some(*units)),
            DataType::Exact { .. }
            | DataType::Approximate { .. }
            | DataType::DecFloat { .. }
            | DataType::Boolean
            | DataType::Date
            | DataType::Time { .. }
            | DataType::Timestamp { .. }
            | DataType::Interval(_)
            | DataType::Array(_)
            | DataType::Multiset(_)
            | DataType::Structured(_)
            | DataType::Reference(_)
            | DataType::Row(_)
            | DataType::Distinct(_)
            | DataType::Json
            | DataType::Extension(_)
            | DataType::Xml(_) => continue,
        };
        (length, rank) = (length.max(n), rank.max(r));
        octets = octets && units.is_none_or(|u| u == CharUnits::Octets);
    }
    let units = if octets { CharUnits::Octets } else { CharUnits::Characters };
    let short = u32::try_from(length).unwrap_or(u32::MAX);
    Some(match (first.is_binary(), rank) {
        (true, 2) => DataType::Lob { kind: LobKind::Binary, length, units: CharUnits::Characters },
        (false, 2) => DataType::Lob { kind: LobKind::Character, length, units },
        (true, 1) => DataType::VarBinary { length: short },
        (true, _) => DataType::Binary { length: short },
        (false, 1) => DataType::Varying { length: short, units },
        (false, _) => DataType::Character { length: short, units },
    })
}

/// The result type of `types` if any is of a type that comes together
/// only with its own kind. Such are a distinct type, a user-defined type,
/// a row, a collection, XML, a type beyond the standard, a truth value,
/// JSON, a datetime and an interval.
fn apart_set_type(types: &[DataType], clause: &str) -> Option<Result<DataType>> {
    // [ISO/IEC 9075-2:2023 §9.5 SR3l] A distinct type is the one member
    // of its subtype family, so values of it come together with its alone.
    if let Some(d) = types.iter().find(|t| matches!(t, DataType::Distinct(_))) {
        if let Some(other) = types.iter().find(|t| *t != d) {
            return Some(Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §9.5 SR3l] {clause}: values of {d} are brought together with values of {other}"
            ))));
        }
        return Some(Ok(d.clone()));
    }
    if let Some(t) = super::structured::user_defined_set_type(types, clause) {
        return Some(t);
    }
    if let Some(t) = super::composite::composite_set_type(types, clause) {
        return Some(t);
    }
    // [ISO/IEC 9075-14:2006 draft §10.3 SR1] XML values come together with
    // XML values alone.
    if types.iter().any(|t| matches!(t, DataType::Xml(_))) {
        return Some(super::xml::xml_set_type(types, clause));
    }
    // \[EXTENSION\] Values of a type beyond the standard come together
    // only with values of the same type (RULES.md D53).
    if let Some(e) = types.iter().find(|t| matches!(t, DataType::Extension(_))) {
        return Some(extension_set_type(e.clone(), types, clause));
    }
    if types.contains(&DataType::Boolean) {
        return Some(boolean_set_type(types, clause));
    }
    // [ISO/IEC 9075-2:2023 §9.5 SR3k] JSON, if all are.
    if types.contains(&DataType::Json) {
        if let Some(other) = types.iter().find(|t| **t != DataType::Json) {
            return Some(Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §9.5 SR3k] {clause}: JSON values and values of {other} are brought together"
            ))));
        }
        return Some(Ok(DataType::Json));
    }
    if let Some(first) = types.iter().find(|t| t.is_datetime()) {
        return Some(datetime_set_type(&first.clone(), types, clause));
    }
    if let Some(DataType::Interval(first)) = types.iter().find(|t| t.is_interval()) {
        return Some(interval_set_type(*first, types, clause));
    }
    None
}

/// The precision of `t`, if a DECFLOAT type.
fn decfloat_precision(t: &DataType) -> Option<u32> {
    if let DataType::DecFloat { precision } = t { Some(*precision) } else { None }
}

/// [§9.3 SR3e] The result type of datetimes of `types`, `first` among
/// them. It is of its fields, WITH TIME ZONE if one is, of the greatest
/// precision.
///
/// # Errors
///
/// SQLCODE -103 if one is not of `first`'s fields.
fn datetime_set_type(first: &DataType, types: &[DataType], clause: &str) -> Result<DataType> {
    if !types.iter().all(|t| first.comparable(t)) {
        return Err(rule(format!(
            "[ISO/IEC 9075:1992 {clause}, §9.3 SR3e] values of {first} are brought together with values of another type"
        )));
    }
    let precision = types.iter().map(datetime_precision).max().unwrap_or(0);
    let zoned = types.iter().any(|t| matches!(t, DataType::Time { zoned: true, .. } | DataType::Timestamp { zoned: true, .. }));
    Ok(if let DataType::Time { .. } = first {
        DataType::Time { precision, zoned }
    } else if let DataType::Timestamp { .. } = first {
        DataType::Timestamp { precision, zoned }
    } else {
        DataType::Date
    })
}

/// \[EXTENSION\] The result type of values of `types`, `e` among them, of a
/// type beyond the standard. It is `e` if all are of it (RULES.md D53).
///
/// # Errors
///
/// SQLCODE -103 if one is of another type.
fn extension_set_type(e: DataType, types: &[DataType], clause: &str) -> Result<DataType> {
    if types.iter().all(|t| *t == e) {
        return Ok(e);
    }
    // [ISO/IEC 9075-2:2023 §9.5 SR3l] Of a family built in it is the least
    // supertype of them all (RULES.md D120).
    if let Some(common) = crate::value::types::family::common_supertype(types) {
        return Ok(common);
    }
    Err(rule(format!("[ISO/IEC 9075:1992 {clause}, §9.3 SR2] values of {e} are brought together with values of another type")))
}

/// [§9.3 SR3f] The result type of intervals of `types`, `first` among
/// them, all of one class. It is of the most significant start and least
/// significant end of their fields, and of the greatest precisions.
///
/// # Errors
///
/// SQLCODE -103 if one is no interval of `first`'s class.
fn interval_set_type(first: Qualifier, types: &[DataType], clause: &str) -> Result<DataType> {
    let mut q = first;
    for t in types {
        let DataType::Interval(other) = t else {
            return Err(rule(format!("[ISO/IEC 9075:1992 {clause}, §9.3 SR3f] intervals are brought together with {t}")));
        };
        if other.year_month() != first.year_month() {
            return Err(rule(format!("[ISO/IEC 9075:1992 {clause}, §9.3 SR3f] INTERVAL {first} and INTERVAL {other} are of two classes")));
        }
        q = q.joined(other, u32::from(q.leading.max(other.leading)));
    }
    Ok(DataType::Interval(q))
}

/// The digits of the second's fraction of `t`, a datetime type.
fn datetime_precision(t: &DataType) -> u32 {
    if let DataType::Time { precision, .. } | DataType::Timestamp { precision, .. } = t { *precision } else { 0 }
}

/// `e`, of type `from`, as a value of `to`, the type values of both are
/// brought together as [§9.3]. It is cast to it, but for two cases. A
/// binary string is kept as it is, of its own octets, as [ISO/IEC
/// 9075-2:2023 §9.5] gives the result's type alone and a cast to a fixed
/// length would extend it with X'00' octets [§6.13 GR13a iii]. A datetime
/// is kept too, of its own instant, as one type holds both [SR3e].
pub(super) fn brought(e: Expr, from: &DataType, to: DataType) -> Expr {
    let kept = *from == to || (from.is_binary() && to.is_binary()) || (from.is_datetime() && to.is_datetime());
    if kept { e } else { Expr::Cast(Box::new(e), to) }
}

impl Binder<'_> {
    /// [ISO/IEC 9075:1992 §6.9] A `<case expression>`. NULLIF (V1, V2) is
    /// CASE WHEN V1 = V2 THEN NULL ELSE V1 END [SR1]. COALESCE (V1, V2,
    /// ...) is CASE WHEN V1 IS NOT NULL THEN V1 ELSE COALESCE (V2, ...) END
    /// [SR2, SR3]. A simple CASE is a searched one whose conditions are
    /// "CO = WO" [SR4b].
    pub(super) fn case(&self, case: &CaseExpression, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        // [ISO/IEC 9075-2:2023 §6.12 SR1a] A CASE abbreviation's values,
        // each evaluated more than once, invoke no function that possibly
        // modifies SQL-data.
        if let CaseExpression::NullIf(..) | CaseExpression::Coalesce(_) = case {
            return self.hosting(false, || self.case_of(case, scope));
        }
        self.case_of(case, scope)
    }

    /// `case`'s work.
    fn case_of(&self, case: &CaseExpression, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let mut whens: Vec<(Cond, Option<&ValueExpression>)> = Vec::new();
        // The type a `?` result takes [ISO/IEC 9075:1992 §17.6 GR5j, l].
        // Elsewhere it takes none, as no rule gives it one.
        let mut taken = None;
        let otherwise = match case {
            CaseExpression::NullIf(a, b) => {
                // [§17.6 GR5l] A `?` takes the other operand's type, and so
                // does NULLIF's result.
                let (condition, b_type) = self.equal(a, b, None, scope)?;
                taken = Some(b_type);
                whens.push((condition, None));
                Some(a)
            }
            CaseExpression::Coalesce(values) => {
                let (last, rest) =
                    values.split_last().ok_or_else(|| rule("[ISO/IEC 9075:1992 §6.9 Format] COALESCE has two values or more"))?;
                // [§17.6 GR5j] A `?` takes the first operand's type. The
                // first is no `?` [GR4h].
                let first = values.first().map(|v| self.value_expression(v, scope)).transpose()?.map(|(_, t)| t);
                taken.clone_from(&first);
                for v in rest {
                    let (e, _) = self.typed_by(v, first.clone(), scope)?;
                    whens.push((Cond::IsNull(e, true), Some(v)));
                }
                Some(last)
            }
            CaseExpression::Simple { operand, whens: simple, otherwise } => {
                // [ISO/IEC 9075-2:2023 §6.12 SR2a] Its operand invokes no
                // function that possibly modifies SQL-data either.
                whens = self.hosting(false, || self.simple_whens(operand, simple, scope))?;
                otherwise.as_ref()
            }
            CaseExpression::Searched { whens: searched, otherwise } => {
                for (condition, result) in searched {
                    whens.push((self.search_condition(condition, scope)?, result.as_ref()));
                }
                otherwise.as_ref()
            }
        };
        self.results(whens, (otherwise, taken), scope)
    }

    /// [ISO/IEC 9075-2:2023 §6.12 SR2e-SR2i] A simple CASE's WHENs, each
    /// the condition (CO EWO1) OR ... OR (CO EWOm) of its `<when operand
    /// list>`, of `operand` CO. Each is "CO = WO" of a `<row value
    /// predicand>` WO, else the predicate WO completes.
    fn simple_whens<'c>(
        &self,
        operand: &'c RowValue,
        simple: &'c [(Vec<WhenOperand>, Option<ValueExpression>)],
        scope: Scope<'_>,
    ) -> Result<Vec<(Cond, Option<&'c ValueExpression>)>> {
        let lone = |row: &'c RowValue| if let [v] = row.as_slice() { Some(v) } else { None };
        let co = lone(operand);
        // [ISO/IEC 9075:1992 §17.6 GR5k] A `?` <when operand> takes the
        // first one's type. The first is no `?` [GR4h].
        let first = match simple.first().and_then(|(list, _)| list.first()) {
            Some(WhenOperand::Value(row, _)) => {
                lone(row).zip(co).map(|(v, _)| self.value_expression(v, scope)).transpose()?.map(|(_, t)| t)
            }
            Some(WhenOperand::Condition(_)) | None => None,
        };
        let mut whens = Vec::new();
        for (list, result) in simple {
            let mut any = None;
            for when in list {
                let condition = match (when, co) {
                    (WhenOperand::Value(row, at), Some(co)) => match lone(row) {
                        Some(value) => self.equal(co, value, first.clone(), scope)?.0,
                        None => self.row_equal(operand, row, *at, scope)?,
                    },
                    (WhenOperand::Value(row, at), None) => self.row_equal(operand, row, *at, scope)?,
                    (WhenOperand::Condition(c), _) => self.search_condition(c, scope)?,
                };
                any = Some(match any {
                    Some(a) => Cond::Or(Box::new(a), Box::new(condition)),
                    None => condition,
                });
            }
            let any = any.ok_or_else(|| rule("[ISO/IEC 9075-2:2023 §6.12] a <when operand list> has a <when operand>"))?;
            whens.push((any, result.as_ref()));
        }
        Ok(whens)
    }

    /// [ISO/IEC 9075-2:2023 §6.12 SR2f i] "CO = WO" of rows, a comparison
    /// predicate written at `at`.
    fn row_equal(&self, operand: &RowValue, row: &RowValue, at: usize, scope: Scope<'_>) -> Result<Cond> {
        let comparison = Predicate::Comparison(operand.clone(), CompOp::Eq, row.clone());
        self.search_condition(&SearchCondition::Predicate(Box::new(comparison), at), scope)
    }

    /// `v` bound, a `?` taking the type `taken`, if any [§17.6 GR5j, k, l],
    /// a string's widened to the longest (`ParameterType::compared`,
    /// RULES.md D3360).
    pub(super) fn typed_by(&self, v: &ValueExpression, taken: Option<DataType>, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        match taken {
            Some(t) => self.typed(v, ParameterType::compared(t), scope),
            None => self.value_expression(v, scope),
        }
    }

    /// [§6.9 SR4a] "a = b", the two comparable, and b's type. A `?` b takes
    /// the type `b_taken` if given [§17.6 GR5k]. Else, of the two, a `?`
    /// takes the other's \[GR5l, m\].
    fn equal(&self, a: &ValueExpression, b: &ValueExpression, b_taken: Option<DataType>, scope: Scope<'_>) -> Result<(Cond, DataType)> {
        let [(x, xt), (y, yt)] = match (b_taken, dynamic_of(b)) {
            (Some(t), Some(_)) => {
                let y = self.typed(b, ParameterType::compared(t), scope)?;
                [self.typed(a, ParameterType::compared(y.1.clone()), scope)?, y]
            }
            (Some(_), None) | (None, _) => self.pair((a, b), scope)?,
        };
        if !xt.comparable(&yt) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §6.9 SR4a, §8.2 SR3] {xt} and {yt} are not comparable")));
        }
        super::multisets::equality_operand(&xt, "the comparison")?;
        // [ISO/IEC 9075-2:2023 §8.2 GR1b iv] Values of a user-defined type
        // are compared by its ordering, by its key or by RF(V1, V2) and 0.
        let ((x, xt), (y, yt)) = self.compared_pair((x, xt), (y, yt), super::structured::Need::Equality)?;
        let characters = xt.is_character() && yt.is_character();
        let by = if characters { self.collation_of(&[self.derived(a)?, self.derived(b)?])? } else { None };
        // A large object by its proxies (`binder/lobs.rs`).
        if let Some((p, q)) = super::lobs::proxied(self.db, (&x, &y), (&xt, &yt), by.as_ref()) {
            return Ok((Cond::Compare(p, CompOp::Eq, q), yt));
        }
        let keyed = |e: Expr| by.as_ref().map_or_else(|| e.clone(), |collation| Expr::sort_key(e.clone(), collation));
        Ok((Cond::Compare(keyed(x), CompOp::Eq, keyed(y)), yt))
    }

    /// [§6.9 SR5-SR7, GR2] The CASE of conditions `whens`, each with its
    /// result, NULL if none, and the ELSE result `otherwise`, NULL if none.
    /// At least one result is not NULL. The type is theirs [§9.3], each cast
    /// to it. A `?` result takes `taken`, else the type of the others, none
    /// of all `?`s [ISO/IEC 9075-2:2023 §20.7 GR5a xvii, GR5b] (RULES.md D3363).
    fn results(
        &self,
        whens: Vec<(Cond, Option<&ValueExpression>)>,
        (otherwise, taken): (Option<&ValueExpression>, Option<DataType>),
        scope: Scope<'_>,
    ) -> Result<(Expr, DataType)> {
        let written: Vec<_> = whens.iter().map(|(_, r)| *r).chain(std::iter::once(otherwise)).collect();
        let mut bound = Vec::new();
        for result in &written {
            bound.push(result.filter(|v| dynamic_of(v).is_none()).map(|v| self.typed_by(v, taken.clone(), scope)).transpose()?);
        }
        let others: Vec<DataType> = bound.iter().flatten().map(|(_, t)| t.clone()).collect();
        let taken = taken.or_else(|| set_type(&others, "§6.9 SR7").ok().filter(|_| !others.is_empty()));
        for (slot, v) in bound.iter_mut().zip(&written) {
            if slot.is_none()
                && let Some(v) = v
            {
                *slot = Some(self.typed_by(v, taken.clone(), scope)?);
            }
        }
        let types: Vec<DataType> = bound.iter().flatten().map(|(_, t)| t.clone()).collect();
        if types.is_empty() {
            return Err(rule("[ISO/IEC 9075:1992 §6.9 SR5] at least one result of a CASE is not NULL"));
        }
        let t = set_type(&types, "§6.9 SR7")?;
        let mut results = bound.into_iter().map(|r| match r {
            Some((e, et)) => brought(e, &et, t.clone()),
            None => Expr::Const(Value::Null),
        });
        let arms: Vec<(Cond, Expr)> = whens.into_iter().map(|(c, _)| (c, results.next().unwrap_or(Expr::Const(Value::Null)))).collect();
        let last = results.next().unwrap_or(Expr::Const(Value::Null));
        Ok((Expr::Case(arms.into(), Box::new(last)), t))
    }

    /// [ISO/IEC 9075:1992 §6.10] CAST (`operand` AS `target`). The operand
    /// is NULL, or a value of a type that casts to the target [SR4].
    pub(super) fn cast(
        &self,
        operand: Option<&ValueExpression>,
        named: &TypeName,
        (format, passing): (Option<&str>, Option<Passing>),
        scope: Scope<'_>,
    ) -> Result<(Expr, DataType)> {
        // [§6.10 SR1, AR1] A domain's data type, if USAGE on it is held.
        let (target, domain) = super::xml::resolved_type(&self.context(), named, self.who())?;
        let (e, t) = match (format, passing) {
            (Some(template), _) => self.formatted(operand, target, template, scope)?,
            (None, Some(passing)) => self.xml_cast_passing(operand, target, passing, scope)?,
            (None, None) => self.cast_to(operand, target, scope)?,
        };
        let Some(d) = domain.filter(|d| !d.constraints.is_empty()) else { return Ok((e, t)) };
        // [GR13] The domain's constraints are checked of the value.
        let checks = DomainChecks { domain: d.name.clone(), checks: self.db.cast_checks(d)? };
        Ok((Expr::Domain(Box::new(e), Arc::new(checks)), t))
    }

    /// CAST of `operand`, or of NULL if none, to `target` [ISO/IEC
    /// 9075:1992 §6.10].
    fn cast_to(&self, operand: Option<&ValueExpression>, target: DataType, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let Some(v) = operand else { return Ok((Expr::Const(Value::Null), target)) };
        // [§17.6 GR5i] A `?` takes the target's type.
        let bound = self.typed(v, ParameterType::Of(target.clone()), scope)?;
        self.cast_bound(bound, target)
    }

    /// CAST of `e`, bound, of type `t`, to `target` [ISO/IEC 9075:1992
    /// §6.10].
    pub(super) fn cast_bound(&self, (e, t): (Expr, DataType), target: DataType) -> Result<(Expr, DataType)> {
        // [ISO/IEC 9075-2:2023 §6.13 SR12, SR13, GR3, GR4] A cast of or to
        // a user-defined or a reference type is by a user-defined cast or
        // to a supertype.
        let user_defined = |x: &DataType| matches!(x, DataType::Structured(_) | DataType::Distinct(_) | DataType::Reference(_));
        // [ISO/IEC 9075-14:2006 draft §6.5 SR2] It is implementation-defined
        // whether BY REF is implicit of an XML type to one, and here it is.
        // A distinct type of an XML type is cast to its source or back by
        // the type's own cast [ISO/IEC 9075-2:2023 §11.51 GR2b, §6.13 SR12]
        // (Feature X013).
        let xml = |x: &DataType| matches!(x, DataType::Xml(_));
        if (xml(&t) || xml(&target)) && !user_defined(&t) && !user_defined(&target) {
            return self.xml_cast((e, t), target, Passing::ByRef);
        }
        let e = if t != target && (user_defined(&t) || user_defined(&target)) {
            match self.user_cast((e, t.clone()), &target)? {
                Ok(cast) => return Ok(cast),
                Err(e) => e,
            }
        } else {
            e
        };
        if !super::composite::castable(&t, &target) {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §6.13 SR7, SR12, SR14, SR15] CAST of {t} to {target} is not valid")));
        }
        self.cast_function(&t, &target)?;
        // [§11.51 GR2b] A distinct type's value is its source's (UV103).
        let (from, to) = (t.represented(), target.represented().clone());
        if from.is_datetime() || to.is_datetime() || from.is_interval() || to.is_interval() {
            return Ok((self.datetime_cast(e, from, to)?, target));
        }
        if !super::datetime::binary_castable(from, &to) {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §6.13 SR7] CAST of {t} to {target} is not valid")));
        }
        Ok((Expr::Cast(Box::new(e), to), target))
    }

    /// [ISO/IEC 9075-2:2023 §6.13 SR4] CAST of `operand` to `target` FORMAT
    /// `template` [Feature T839]. It is of a datetime to a character string
    /// or back, so not of NULL. A `?` takes the target's type.
    fn formatted(&self, operand: Option<&ValueExpression>, target: DataType, template: &str, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let Some(v) = operand else {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §6.13 SR4] CAST of NULL to {target} has no FORMAT, NULL being of no type")));
        };
        let (e, t) = self.typed(v, ParameterType::Of(target.clone()), scope)?;
        let f = formatted_cast(&t, &target, template, self.now)?;
        Ok((Expr::Call(ScalarRef(f), vec![e]), target))
    }

    /// [ISO/IEC 9075:1992 §7.11] A `<scalar subquery>`, of degree one [SR1].
    pub(super) fn scalar_subquery(&self, s: &Subquery, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let (bound, types) = self.subquery(s, scope, Use::Rows)?;
        let [t] = types.as_slice() else {
            return Err(rule(format!("[ISO/IEC 9075:1992 §7.11 SR1] a <scalar subquery> is of degree one, not {}", types.len())));
        };
        Ok((Expr::Subquery(bound, 0), t.clone()))
    }
}
