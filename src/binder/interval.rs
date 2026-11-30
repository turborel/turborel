//! [ISO/IEC 9075:1992 §6.14, §6.15, §8.11] Intervals as a statement binds
//! them. This is the arithmetic of datetimes and intervals and its types,
//! the difference of two datetimes, `<time zone>`, and OVERLAPS.

use std::sync::Arc;

use super::datetime::shown;
use super::expression::dynamic_of;
use super::{Binder, Scope, rule};
use crate::ast::{RowValue, ValueExpression};
use crate::error::{Code, Result, SqlError, SqlState, fail_with};
use crate::functions::{ScalarFunction, ScalarRef};
use crate::logical::{Cond, Expr};
use crate::value::datetime::{Datetime, Field, MAX_DISPLACEMENT, MAX_TIME_PRECISION, MIN_DISPLACEMENT, displacement_range};
use crate::value::interval::{MAX_LEADING_PRECISION, Qualifier, difference, minutes};
use crate::value::{ArithOp, CompOp, DataType, NARROW_EXACT_PRECISION, Spelled, Value};

/// The qualifier of `t`, if an interval type.
fn qualifier(t: &DataType) -> Option<Qualifier> {
    if let DataType::Interval(q) = t { Some(*q) } else { None }
}

/// [ISO/IEC 9075:1992 §6.14 SR3] Whether an interval of `q` may be added
/// to a datetime of `t`, that is, whether its fields are all the
/// datetime's.
fn fits(t: &DataType, q: Qualifier) -> bool {
    let has = |f: Field| match t {
        DataType::Date => matches!(f, Field::Year | Field::Month | Field::Day),
        DataType::Time { .. } => matches!(f, Field::Hour | Field::Minute | Field::Second),
        DataType::Timestamp { .. } => true,
        DataType::Character { .. }
        | DataType::Varying { .. }
        | DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Interval(_)
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Distinct(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => false,
    };
    q.fields().all(has)
}

/// The error of a datetime of `t` added to an interval of `q` whose fields
/// it does not hold.
fn not_added(t: &DataType, q: Qualifier) -> SqlError {
    rule(format!("[ISO/IEC 9075:1992 §6.14 SR3] INTERVAL {q} is not added to or subtracted from {t}"))
}

/// [ISO/IEC 9075:1992 §6.15 GR6] (A - B) Q.
struct Difference {
    qualifier: Qualifier,
}

impl ScalarFunction for Difference {
    fn name(&self) -> &'static str {
        "-"
    }
    fn return_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(DataType::Interval(self.qualifier))
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        let (Some(Value::Datetime(a)), Some(Value::Datetime(b))) = (args.first(), args.get(1)) else { return Ok(Value::Null) };
        difference(a, b, self.qualifier)
    }
}

/// [ISO/IEC 9075:1992 §6.14 GR4] A datetime AT a time zone. It is the same
/// instant, of the displacement given, or of the session's, `local`.
struct AtZone {
    local: i16,
}

impl ScalarFunction for AtZone {
    fn name(&self) -> &'static str {
        "AT TIME ZONE"
    }
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        Ok(args.first().cloned().unwrap_or(DataType::Date))
    }
    /// [GR2] It is null of a null displacement. A displacement out of
    /// `MIN_DISPLACEMENT` to `MAX_DISPLACEMENT` raises 22009 [ISO/IEC
    /// 9075-2:2023 §6.42 GR5b ii 2 A].
    fn call(&self, args: &[Value]) -> Result<Value> {
        let zone = match args.get(1) {
            None => Some(self.local),
            Some(Value::Interval(i)) => minutes(i),
            Some(_) => return Ok(Value::Null),
        };
        let Some(Value::Datetime(d)) = args.first() else { return Ok(Value::Null) };
        match zone.filter(|z| (MIN_DISPLACEMENT..=MAX_DISPLACEMENT).contains(z)) {
            Some(zone) => Ok(Value::Datetime(Datetime { zone, zoned: true, ..*d })),
            None => fail_with(
                Code::Data,
                SqlState::INVALID_TIME_ZONE_DISPLACEMENT,
                format!("[ISO/IEC 9075-2:2023 §6.42 GR5b ii 2 A] a time zone displacement is not {}", displacement_range()),
            ),
        }
    }
}

/// The type `t` WITH TIME ZONE.
fn zoned(t: DataType) -> DataType {
    match t {
        DataType::Time { precision, .. } => DataType::Time { precision, zoned: true },
        DataType::Timestamp { precision, .. } => DataType::Timestamp { precision, zoned: true },
        DataType::Date
        | DataType::Character { .. }
        | DataType::Varying { .. }
        | DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Interval(_)
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Distinct(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => t,
    }
}

/// [ISO/IEC 9075:1992 §16.5 SR1, §6.14 SR4] Whether `t` is INTERVAL HOUR
/// TO MINUTE, a time zone displacement's type.
pub fn is_displacement(t: &DataType) -> bool {
    qualifier(t).is_some_and(|q| q.start == Field::Hour && q.end == Field::Minute)
}

/// The value of the time zone displacement `v`, an interval HOUR TO
/// MINUTE, in minutes, if it is one from `MIN_DISPLACEMENT` to
/// `MAX_DISPLACEMENT` [ISO/IEC 9075-2:2023 §19.4 GR1b i].
pub fn displacement_of(v: &Value) -> Option<i16> {
    let Value::Interval(i) = v else { return None };
    minutes(i).filter(|z| (MIN_DISPLACEMENT..=MAX_DISPLACEMENT).contains(z))
}

/// The error of an operand of datetime arithmetic that is no interval.
fn not_interval(t: &DataType) -> SqlError {
    rule(format!("[ISO/IEC 9075:1992 §6.14, §6.15] a datetime is added to or subtracted from an interval, not {t}"))
}

/// [ISO/IEC 9075:1992 §6.15 GR4f, GR5e] `q` of the most leading digits,
/// so the result of an operation loses none.
fn widest(q: Qualifier) -> Qualifier {
    Qualifier::new(q.start, q.end, MAX_LEADING_PRECISION, u32::from(q.fraction))
}

/// `CASE WHEN when THEN then ELSE otherwise END`.
fn case(when: Cond, then: Expr, otherwise: Expr) -> Expr {
    Expr::Case(vec![(when, then)].into(), Box::new(otherwise))
}

/// `a op b`.
fn compare(a: &Expr, op: CompOp, b: &Expr) -> Cond {
    Cond::Compare(a.clone(), op, b.clone())
}

/// `a AND b`.
fn and(a: Cond, b: Cond) -> Cond {
    Cond::And(Box::new(a), Box::new(b))
}

/// `a OR b`.
fn or(a: Cond, b: Cond) -> Cond {
    Cond::Or(Box::new(a), Box::new(b))
}

/// [ISO/IEC 9075:1992 §8.11 GR3, GR5] The start and the end of the period
/// from `d` to `e`. S = E and T = D if D is null or E < D. Else S = D and
/// T = E.
fn ordered(d: &Expr, e: &Expr) -> (Expr, Expr) {
    let reversed = || or(Cond::IsNull(d.clone(), false), compare(e, CompOp::Lt, d));
    (case(reversed(), e.clone(), d.clone()), case(reversed(), d.clone(), e.clone()))
}

/// [ISO/IEC 9075:1992 §8.11 GR6] Whether the periods from `s1` to `t1`
/// and from `s2` to `t2` overlap.
fn overlap((s1, t1): (&Expr, &Expr), (s2, t2): (&Expr, &Expr)) -> Cond {
    let after = |sa: &Expr, sb: &Expr, ta: &Expr, tb: &Expr| {
        and(compare(sa, CompOp::Gt, sb), Cond::Not(Box::new(and(compare(sa, CompOp::Ge, tb), compare(ta, CompOp::Ge, tb)))))
    };
    let same = and(compare(s1, CompOp::Eq, s2), or(compare(t1, CompOp::Ne, t2), compare(t1, CompOp::Eq, t2)));
    or(or(after(s1, s2, t1, t2), after(s2, s1, t2, t1)), same)
}

/// [ISO/IEC 9075:1992 §17.6 GR5f-h] The type of a `?` operand of `op` beside
/// one of type `other`, `first` if it stands first. Beside a datetime it
/// adds to, it is an interval of the longest fields \[GR5f\]. After an
/// interval it multiplies or divides, it is the longest whole number
/// \[GR5g\]. Else it is `other` \[GR5h\].
pub(super) fn assumed(op: ArithOp, other: DataType, first: bool) -> DataType {
    let added = op == ArithOp::Add || (op == ArithOp::Sub && !first);
    if other.is_datetime() && added {
        let fraction = if other == DataType::Date { 0 } else { MAX_TIME_PRECISION };
        let (start, end) = if other == DataType::Date { (Field::Year, Field::Month) } else { (Field::Day, Field::Second) };
        return DataType::Interval(Qualifier::new(start, end, MAX_LEADING_PRECISION, fraction));
    }
    if qualifier(&other).is_some() && !first && matches!(op, ArithOp::Mul | ArithOp::Div) {
        return DataType::Exact { precision: NARROW_EXACT_PRECISION, scale: 0, spelled: Spelled::Numeric };
    }
    other
}

impl Binder<'_> {
    /// [ISO/IEC 9075:1992 §6.14, §6.15] `a` `op` `b`, of types `ta` and
    /// `tb`, one a datetime or an interval. A datetime plus or minus an
    /// interval of its fields, or an interval plus a datetime, is a
    /// datetime \[§6.14 SR3\]. Two intervals of one class added or
    /// subtracted are an interval of the fields of both \[§6.15 SR3c,
    /// SR4\]. An interval times or divided by a number, or a number times
    /// an interval, is an interval. A `?` beside a TIME, if `dynamic`, is
    /// the interval §17.6 GR5f gives it, of DAY though a time has none,
    /// because days do not move a time of day.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 for any other.
    pub(super) fn temporal(
        &self,
        (a, ta): (Expr, DataType),
        op: ArithOp,
        (b, tb): (Expr, DataType),
        dynamic: bool,
    ) -> Result<(Expr, DataType)> {
        let additive = matches!(op, ArithOp::Add | ArithOp::Sub);
        let arith = |x: Expr, y: Expr| Expr::Arith(Box::new(x), op, Box::new(y));
        if ta.is_datetime() && additive {
            let q = qualifier(&tb).ok_or_else(|| not_interval(&tb))?;
            return if dynamic || fits(&ta, q) { Ok((arith(shown(a, ta.clone(), self.now), b), ta)) } else { Err(not_added(&ta, q)) };
        }
        if tb.is_datetime() && op == ArithOp::Add {
            let q = qualifier(&ta).ok_or_else(|| not_interval(&ta))?;
            return if dynamic || fits(&tb, q) { Ok((arith(a, shown(b, tb.clone(), self.now)), tb)) } else { Err(not_added(&tb, q)) };
        }
        let refused = || rule(format!("[ISO/IEC 9075:1992 §6.14, §6.15] {ta} {} {tb} is no datetime or interval arithmetic", op.symbol()));
        let number = |t: &DataType| t.is_numeric();
        let t = match (qualifier(&ta), qualifier(&tb)) {
            (Some(x), Some(y)) => {
                if !additive || x.year_month() != y.year_month() {
                    return Err(refused());
                }
                let leading = u32::from(x.leading.max(y.leading)).saturating_add(1).min(MAX_LEADING_PRECISION);
                x.joined(&y, leading)
            }
            (Some(x), None) => {
                if !matches!(op, ArithOp::Mul | ArithOp::Div) || !number(&tb) {
                    return Err(refused());
                }
                widest(x)
            }
            (None, Some(y)) => {
                if op != ArithOp::Mul || !number(&ta) {
                    return Err(refused());
                }
                widest(y)
            }
            (None, None) => return Err(refused()),
        };
        Ok((arith(a, b), DataType::Interval(t)))
    }

    /// [ISO/IEC 9075:1992 §6.15] (`minuend` - `subtrahend`) `q`. The two are
    /// datetimes of the same fields \[SR5\], and their difference is an
    /// interval of `q` \[GR6\]. An interval of years and months is only of
    /// datetimes that have them.
    pub(super) fn difference(
        &self,
        (minuend, subtrahend): (&ValueExpression, &ValueExpression),
        q: Qualifier,
        scope: Scope<'_>,
    ) -> Result<(Expr, DataType)> {
        let (a, ta) = self.value_expression(minuend, scope)?;
        let (b, tb) = self.value_expression(subtrahend, scope)?;
        if !ta.is_datetime() || !ta.comparable(&tb) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §6.15 SR5] the difference of {ta} and {tb}, not datetimes of the same fields")));
        }
        if q.year_month() && matches!(ta, DataType::Time { .. }) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §6.15 GR6] a time has no years or months: INTERVAL {q}")));
        }
        let args = vec![shown(a, ta, self.now), shown(b, tb, self.now)];
        Ok((Expr::Call(ScalarRef(Arc::new(Difference { qualifier: q })), args), DataType::Interval(q)))
    }

    /// [ISO/IEC 9075:1992 §6.14] `source` AT TIME ZONE `zone`, or AT LOCAL
    /// for none. The source is a time or timestamp \[SR5a\], and the zone
    /// is INTERVAL HOUR TO MINUTE \[SR4\]. The result is its instant, WITH
    /// TIME ZONE, of that displacement.
    pub(super) fn at_zone(&self, source: &ValueExpression, zone: Option<&ValueExpression>, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let (e, t) = self.value_expression(source, scope)?;
        if !matches!(t, DataType::Time { .. } | DataType::Timestamp { .. }) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §6.14 SR1, SR5a] {t} has no time zone")));
        }
        let mut args = vec![shown(e, t.clone(), self.now)];
        if let Some(z) = zone {
            let (ze, zt) = self.value_expression(z, scope)?;
            if !is_displacement(&zt) {
                return Err(rule(format!("[ISO/IEC 9075:1992 §6.14 SR4] a time zone is INTERVAL HOUR TO MINUTE, not {zt}")));
            }
            args.push(ze);
        }
        Ok((Expr::Call(ScalarRef(Arc::new(AtZone { local: self.now.zone() })), args), zoned(t)))
    }

    /// [ISO/IEC 9075:1992 §8.11] `left` OVERLAPS `right`. Each is a row of
    /// two \[SR1\]. Its first value is a datetime, the two first values
    /// comparable \[SR2\], and its second a datetime comparable with the
    /// first or an interval of its fields \[SR3\].
    pub(super) fn overlaps(&self, left: &RowValue, right: &RowValue, scope: Scope<'_>) -> Result<Cond> {
        // [ISO/IEC 9075:1992 §17.6 GR5n] A `?` beginning a period takes the
        // other period's type, or if both begin so, TIMESTAMP WITH TIME
        // ZONE.
        let dynamic = |row: &RowValue| row.first().is_some_and(|e| dynamic_of(e).is_some());
        let ((d1, e1, type1), (d2, e2, type2)) = match (dynamic(left), dynamic(right)) {
            (true, false) => {
                let later = self.period(right, None, scope)?;
                (self.period(left, Some(later.2.clone()), scope)?, later)
            }
            (false, true) => {
                let earlier = self.period(left, None, scope)?;
                let later = self.period(right, Some(earlier.2.clone()), scope)?;
                (earlier, later)
            }
            (both, _) => {
                let zoned = both.then_some(DataType::Timestamp { precision: MAX_TIME_PRECISION, zoned: true });
                (self.period(left, zoned.clone(), scope)?, self.period(right, zoned, scope)?)
            }
        };
        if !type1.comparable(&type2) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §8.11 SR2] {type1} and {type2} are not comparable")));
        }
        let ((s1, t1), (s2, t2)) = (ordered(&d1, &e1), ordered(&d2, &e2));
        Ok(overlap((&s1, &t1), (&s2, &t2)))
    }

    /// [ISO/IEC 9075:1992 §8.11 SR1-SR3, GR2, GR4] A period of OVERLAPS, as
    /// its start, its end and its type. A `?` start takes the type `taken`,
    /// if any. The end is the start plus an interval if one is given.
    fn period(&self, row: &RowValue, taken: Option<DataType>, scope: Scope<'_>) -> Result<(Expr, Expr, DataType)> {
        let [first, second] = row.as_slice() else {
            return Err(rule(format!("[ISO/IEC 9075:1992 §8.11 SR1] a period of OVERLAPS has two values, not {}", row.len())));
        };
        let (d, td) = self.typed_by(first, taken, scope)?;
        if !td.is_datetime() {
            return Err(rule(format!("[ISO/IEC 9075:1992 §8.11 SR2] a period begins with a datetime, not {td}")));
        }
        let (x, tx) = self.value_expression(second, scope)?;
        if tx.is_datetime() {
            if !td.comparable(&tx) {
                return Err(rule(format!("[ISO/IEC 9075:1992 §8.11 SR3b] {td} and {tx} are not comparable")));
            }
            return Ok((d, x, td));
        }
        let q = qualifier(&tx)
            .ok_or_else(|| rule(format!("[ISO/IEC 9075:1992 §8.11 SR3] a period ends with a datetime or an interval, not {tx}")))?;
        if !fits(&td, q) {
            return Err(not_added(&td, q));
        }
        let end = Expr::Arith(Box::new(shown(d.clone(), td.clone(), self.now)), ArithOp::Add, Box::new(x));
        Ok((d, end, td))
    }
}
