//! The kinds of values a probe places one among another of
//! (`probe::placed`).

use crate::value::{DataType, Value};

/// The kinds of values `placed` places one among another of.
pub(super) enum Kind {
    /// Character strings.
    Text,
    /// Exact numbers.
    Exact,
    /// Approximate numbers.
    Approximate,
    /// Decimal floating-point numbers.
    DecFloat,
    /// Binary strings.
    Binary,
    /// Truth values.
    Boolean,
    /// Datetimes.
    Datetime,
    /// Intervals.
    Interval,
    /// Any other, and the null value, which are placed among none.
    Other,
}

/// The kind of the values of a column of type `t`.
pub(super) fn column_kind(t: &DataType) -> Kind {
    match t {
        DataType::Character { .. } | DataType::Varying { .. } => Kind::Text,
        DataType::Exact { .. } => Kind::Exact,
        DataType::Approximate { .. } => Kind::Approximate,
        DataType::DecFloat { .. } => Kind::DecFloat,
        DataType::Binary { .. } | DataType::VarBinary { .. } => Kind::Binary,
        DataType::Boolean => Kind::Boolean,
        DataType::Date | DataType::Time { .. } | DataType::Timestamp { .. } => Kind::Datetime,
        DataType::Interval(..) => Kind::Interval,
        DataType::Lob { .. }
        | DataType::Array(..)
        | DataType::Multiset(..)
        | DataType::Row(..)
        | DataType::Distinct(..)
        | DataType::Structured(..)
        | DataType::Reference(..)
        | DataType::Json
        | DataType::Xml(..)
        | DataType::Extension(..) => Kind::Other,
    }
}

/// The kind of `v`.
pub(super) fn value_kind(v: &Value) -> Kind {
    match v {
        Value::Char(_) => Kind::Text,
        Value::Exact(_) => Kind::Exact,
        Value::Approx(_) => Kind::Approximate,
        Value::DecFloat(_) => Kind::DecFloat,
        Value::Binary(_) => Kind::Binary,
        Value::Bool(_) => Kind::Boolean,
        Value::Datetime(_) => Kind::Datetime,
        Value::Interval(_) => Kind::Interval,
        Value::Null
        | Value::Lob(_)
        | Value::Array(_)
        | Value::Multiset(_)
        | Value::Row(_)
        | Value::Structured(_)
        | Value::Reference(_)
        | Value::Json(_)
        | Value::Xml(_)
        | Value::Extension(_) => Kind::Other,
    }
}
