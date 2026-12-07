//! \[EXTENSION\] A value written so an INSERT gives a column that value
//! (RULES.md D4167, D4179). A value is its `<literal>`, cast to the
//! column's type where its literal alone would not be of that type. A
//! large object is read whole. A reference is its octets cast, as no
//! literal is of a reference type. A structured value is the value its
//! type's constructor gives with each attribute set by its mutator
//! [ISO/IEC 9075-2:2023 §6.19, §6.20, §4.9.3.2], as no literal is of a
//! structured type either. A collection or a row that holds either is
//! written element by element so.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::super::{ident, qualified};
use crate::catalog::{Catalog, QualifiedName};
use crate::error::{Code, Result, SqlError};
use crate::value::lob::LobKind;
use crate::value::types::Structured;
use crate::value::{DataType, Value};

/// The attributes of each structured type, by its schema and name, each
/// its name and declared type, inherited first.
#[derive(Debug, Default)]
pub(in crate::db::direct::script) struct Shapes(HashMap<(String, String), Vec<(String, DataType)>>);

impl Shapes {
    /// The attributes of each structured type of `catalog`.
    pub(in crate::db::direct::script) fn of(catalog: &dyn Catalog) -> Shapes {
        let each = catalog.structured_types().into_iter().map(|s| {
            let attributes = s.attributes.iter().map(|a| (a.name.clone(), a.data_type.clone())).collect();
            ((s.name.auth.clone(), s.name.ident.clone()), attributes)
        });
        Shapes(each.collect())
    }
}

/// `v`, a value of a site of type `t`, written so an INSERT gives the
/// site that value, the structured types' attributes in `shapes`.
///
/// # Errors
///
/// A large object cannot be read; SQLCODE -900 if a structured value is
/// of a type `shapes` has not.
pub(in crate::db::direct::script) fn value_literal(v: &Value, t: &DataType, shapes: &Shapes) -> Result<String> {
    if let Value::Lob(lob) = v {
        let octets = lob.bounded(u64::MAX)?.unwrap_or_default();
        return Ok(match lob.kind() {
            // Written as a character string's, so a line break in it goes by
            // a Unicode escape (RULES.md D4167).
            LobKind::Character => Value::Char(String::from_utf8_lossy(&octets).as_ref().into()).to_literal(),
            LobKind::Binary => hex(&octets),
        });
    }
    // A reference is the octets it is (RULES.md D4179).
    if let Value::Reference(octets) = v {
        return Ok(format!("CAST({} AS {t})", hex(octets.bytes())));
    }
    if let Value::Structured(s) = v {
        return constructed(s, shapes);
    }
    if let Value::Array(items) | Value::Multiset(items) = v
        && items.iter().any(unwritten)
    {
        let (word, element) = if let DataType::Array(a) = t {
            ("ARRAY", &a.element)
        } else if let DataType::Multiset(m) = t {
            ("MULTISET", &m.element)
        } else {
            return Err(unwritable(t));
        };
        let written = items.iter().map(|e| value_literal(e, element, shapes)).collect::<Result<Vec<_>>>()?;
        return Ok(format!("CAST({word}[{}] AS {t})", written.join(", ")));
    }
    if let Value::Row(fields) = v
        && fields.iter().any(unwritten)
    {
        let DataType::Row(r) = t else { return Err(unwritable(t)) };
        let typed = fields.iter().zip(&r.fields).map(|(f, d)| value_literal(f, &d.data_type, shapes));
        return Ok(format!("CAST(ROW({}) AS {t})", typed.collect::<Result<Vec<_>>>()?.join(", ")));
    }
    let literal = v.to_literal();
    if v.is_null() || literal_is_typed(t) {
        return Ok(literal);
    }
    Ok(format!("CAST({literal} AS {t})"))
}

/// Whether `v` holds a value no literal writes, a structured value or a
/// reference.
fn unwritten(v: &Value) -> bool {
    if matches!(v, Value::Structured(_) | Value::Reference(_)) {
        return true;
    }
    if let Value::Array(items) | Value::Multiset(items) | Value::Row(items) = v {
        return items.iter().any(unwritten);
    }
    false
}

/// `s` written as `NEW` of its most specific type, each attribute set by
/// its mutator in turn [ISO/IEC 9075-2:2023 §6.19, §4.9.3.2].
///
/// # Errors
///
/// SQLCODE -900 if its type is not in `shapes`.
fn constructed(s: &Structured, shapes: &Shapes) -> Result<String> {
    let of = QualifiedName { auth: s.of.schema.clone(), ident: s.of.name.clone() };
    let Some(attributes) = shapes.0.get(&(of.auth.clone(), of.ident.clone())) else {
        let msg = format!("[EXTENSION] SCRIPT DATABASE writes no value of {of}, a type it does not find");
        return Err(SqlError::new(Code::Unsupported, msg));
    };
    let mut out = format!("NEW {}()", qualified(&of));
    for (value, (name, t)) in s.attributes.iter().zip(attributes) {
        let written = value_literal(value, t, shapes)?;
        // Writing to a `String` cannot fail.
        let _ = write!(out, ".{}({written})", ident(name));
    }
    Ok(out)
}

/// The refusal of a value of `t` the script cannot write.
fn unwritable(t: &DataType) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[EXTENSION] SCRIPT DATABASE writes no value of {t}"))
}

/// `octets` as a `<binary string literal>`.
fn hex(octets: &[u8]) -> String {
    octets.iter().fold("X'".to_owned(), |mut out, b| {
        // Writing to a `String` cannot fail.
        let _ = write!(out, "{b:02X}");
        out
    }) + "'"
}

/// Whether a value of type `t` is written as a literal of `t`'s kind,
/// which assignment takes as it is [ISO/IEC 9075-2:2023 §9.2].
fn literal_is_typed(t: &DataType) -> bool {
    match t {
        DataType::Character { .. }
        | DataType::Varying { .. }
        | DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Date
        | DataType::Time { .. }
        | DataType::Timestamp { .. }
        | DataType::Interval(_) => true,
        DataType::DecFloat { .. }
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Row(_)
        | DataType::Distinct(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Json
        | DataType::Xml(_)
        | DataType::Extension(_) => false,
    }
}
