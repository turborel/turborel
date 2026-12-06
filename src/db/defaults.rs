//! \[EXTENSION\] Column defaults [ISO/IEC 9075:1992 §11.5]. This is the
//! default value a `<default clause>` puts in a column descriptor, the rows
//! of a table filled with them, and ALTER COLUMN, which sets or drops one
//! \[§11.12 to §11.14\], or alters an identity column or a generated
//! column.

use std::sync::Arc;

use super::sequences::Epochs;
use super::{State, rule};
use crate::ast::{AlterColumnAction, DefaultOption, Literal};
use crate::catalog::{ColumnDefault, ColumnDesc, Principal, QualifiedName, TableDesc};
use crate::error::Result;
use crate::storage::Row;
use crate::value::datetime::Now;
use crate::value::lob::{Lob, LobKind};
use crate::value::{DataType, Decimal, Value, assign, compare};

/// [ISO/IEC 9075:1992 §11.5 SR3b] The least length of a column whose
/// default is CURRENT_USER, SESSION_USER or SYSTEM_USER.
const USER_LENGTH: u32 = 128;

/// [ISO/IEC 9075:1992 §11.5] The default value `option` puts in the
/// descriptor of a column of type `subject` [SR1, GR1].
///
/// # Errors
///
/// SQLCODE -103 if the option does not suit the type [SR3].
pub(super) fn default_of(subject: &DataType, option: &DefaultOption, zone: i16) -> Result<ColumnDefault> {
    // [ISO/IEC 9075-2:2023 §11.5 SR3b] A distinct type of no collection
    // type takes the null value alone.
    let collection = matches!(subject.represented(), DataType::Array(_) | DataType::Multiset(_));
    if matches!(subject, DataType::Distinct(_)) && !collection && !matches!(option, DefaultOption::Null) {
        return Err(rule(format!("[ISO/IEC 9075-2:2023 §11.5 SR3b] the default of a column of {subject}, a user-defined type, is NULL")));
    }
    let literal = match option {
        DefaultOption::Null => return Ok(ColumnDefault::Value(Value::Null)),
        // [ISO/IEC 9075-2:2023 §11.5 SR4e, §6.5 GR1] A collection type of
        // its kind, or a distinct type of one, takes the collection of no
        // element.
        DefaultOption::Empty(kind) => {
            let Some(empty) = kind.empty_of(subject) else {
                return Err(rule(format!(
                    "[ISO/IEC 9075-2:2023 §11.5 SR4e] {} is the default only of a collection type of its kind, or a distinct type of one, not {subject}",
                    kind.empty_written()
                )));
            };
            return Ok(ColumnDefault::Value(empty));
        }
        DefaultOption::User(f) => {
            let long = if let DataType::Character { length, .. } | DataType::Varying { length, .. } = subject {
                *length >= USER_LENGTH
            } else {
                false
            };
            if !long {
                return Err(rule(format!(
                    "[ISO/IEC 9075:1992 §11.5 SR3b] an authorization identifier is the default only of a character string of at least {USER_LENGTH} characters, not {subject}"
                )));
            }
            return Ok(ColumnDefault::User(*f));
        }
        // [SR3c] Of the same fields as the column. \[GR1d\] It is taken as
        // the statement that takes it runs.
        DefaultOption::Datetime(f) => {
            let t = crate::binder::datetime_function_type(*f);
            if !subject.is_datetime() || !t.comparable(subject) {
                return Err(rule(format!("[ISO/IEC 9075:1992 §11.5 SR3c] the default {t} is not a value of {subject}")));
            }
            let precision = if let DataType::Time { precision, .. } | DataType::Timestamp { precision, .. } = t { precision } else { 0 };
            return Ok(ColumnDefault::Datetime(f.moment, precision, f.local));
        }
        DefaultOption::Literal(l) => l,
    };
    // [GR1b] Its value, a fixed-length string padded.
    Ok(ColumnDefault::Value(assign(literal_value(literal, subject, zone)?, subject, "ISO/IEC 9075:1992 §11.5 GR1b")?))
}

/// [ISO/IEC 9075:1992 §11.5 SR3a] The value of `literal`, the default of a
/// column of `subject`, before it is assigned to it.
///
/// # Errors
///
/// SQLCODE -103 if it does not suit the type.
fn literal_value(literal: &Literal, subject: &DataType, zone: i16) -> Result<Value> {
    let not_of = || rule(format!("[ISO/IEC 9075:1992 §11.5 SR3a] the default is not a <literal> of {subject}"));
    match literal {
        Literal::Character(s) => character_default(s, subject).unwrap_or_else(|| Err(not_of())),
        Literal::Exact(d) => {
            if subject.is_numeric() {
                exact_default(*d, subject)
            } else {
                Err(not_of())
            }
        }
        // [ISO/IEC 9075-2:2023 §11.5 SR4a iv] Of an approximate type.
        // [EXTENSION] Of DECFLOAT too, of which SR4a says nothing.
        Literal::Approximate(f) => {
            matches!(subject, DataType::Approximate { .. } | DataType::DecFloat { .. }).then_some(Value::Approx(*f)).ok_or_else(not_of)
        }
        // [ISO/IEC 9075-2:2023 §11.5 SR4a vii] A `<boolean literal>` of a
        // Boolean column. UNKNOWN is the null value \[§4.6.1\].
        Literal::Boolean(b) => (*subject == DataType::Boolean).then(|| b.map_or(Value::Null, Value::Bool)).ok_or_else(not_of),
        // [ISO/IEC 9075-2:2023 §11.5 SR4a ii] A binary string no longer
        // than the column. \[GR2a iv, GR2a v\] One of a fixed length is
        // extended with X'00' octets, with no warning.
        Literal::Binary(b) => {
            let length = if let DataType::Binary { length } | DataType::VarBinary { length } = subject {
                u64::from(*length)
            } else if let DataType::Lob { kind: LobKind::Binary, length, .. } = subject {
                *length
            } else {
                return Err(not_of());
            };
            if u64::from(b.len()) > length {
                return Err(rule(format!("[ISO/IEC 9075-2:2023 §11.5 SR4a ii] the default X'{b}' is longer than {subject}")));
            }
            subject.kind().cast(Value::Binary(b.clone()), subject)
        }
        // [SR3a vi] An interval of the column's class, in its fields.
        Literal::Interval(i) => {
            if !subject.kind().comparable(&DataType::Interval(i.qualifier)) || !subject.is_interval() {
                return Err(rule(format!(
                    "[ISO/IEC 9075:1992 §11.5 SR3a vi] the default {} is not of {subject}",
                    Value::Interval(*i).to_literal()
                )));
            }
            Ok(Value::Interval(*i))
        }
        // [SR3a v] A datetime of the same fields, of the defining session's
        // displacement if it writes none \[§5.3 SR18\].
        Literal::Datetime(w) => {
            let value = crate::binder::datetime_literal(w, zone);
            if !subject.is_datetime() || value.kind().is_none_or(|k| !k.comparable(subject)) {
                return Err(rule(format!(
                    "[ISO/IEC 9075:1992 §11.5 SR3a v] the default {} is not of the fields of {subject}",
                    value.to_literal()
                )));
            }
            Ok(value)
        }
    }
}

/// [ISO/IEC 9075:1992 §11.5 SR3a iii, iv] The value of the exact numeric
/// literal `d` as the default of a column of `subject`, a numeric type. An
/// exact type takes it if it holds it without losing a significant digit.
/// An approximate type takes any number.
///
/// # Errors
///
/// SQLCODE -103 if an exact type would lose a digit.
fn exact_default(d: Decimal, subject: &DataType) -> Result<Value> {
    let exact = Value::Exact(d);
    if !subject.is_numeric() || matches!(subject, DataType::Approximate { .. } | DataType::DecFloat { .. }) {
        return Ok(exact);
    }
    let kept = assign(exact.clone(), subject, "ISO/IEC 9075:1992 §11.5 SR3a iii")
        .ok()
        .filter(|v| compare(v, &exact) == Some(std::cmp::Ordering::Equal));
    kept.ok_or_else(|| rule(format!("[ISO/IEC 9075:1992 §11.5 SR3a iii] the default {d} loses digits in {subject}")))
}

/// [ISO/IEC 9075:1992 §11.5 SR3a i] The value of the character string
/// literal `s` as the default of a column of `subject`. A character string
/// type takes it if it is no longer than the type. \[EXTENSION\] A type
/// beyond the standard takes it as CAST to it makes it (RULES.md D53).
/// Another type takes none.
///
/// # Errors
///
/// SQLCODE -103 if it is longer than the column. CAST's errors.
fn character_default(s: &str, subject: &DataType) -> Option<Result<Value>> {
    match subject {
        DataType::Character { length, units } | DataType::Varying { length, units } => {
            if units.count(s) > usize::try_from(*length).unwrap_or(usize::MAX) {
                return Some(Err(rule(format!("[ISO/IEC 9075:1992 §11.5 SR3a i] the default '{s}' is longer than {subject}"))));
            }
            Some(Ok(Value::Char(s.into())))
        }
        // [ISO/IEC 9075-2:2023 §11.5 SR4a i] A character large object too
        // takes it, as a value held in its record.
        DataType::Lob { kind: LobKind::Character, length, units } => {
            if u64::try_from(units.count(s)).unwrap_or(u64::MAX) > *length {
                return Some(Err(rule(format!("[ISO/IEC 9075-2:2023 §11.5 SR4a i] the default '{s}' is longer than {subject}"))));
            }
            Some(Ok(Value::Lob(Lob::of_text(s))))
        }
        DataType::Extension(e) => Some(e.kind.cast(Value::Char(s.into()), subject)),
        // [EXTENSION] JSON text, parsed as CAST to JSON parses it.
        DataType::Json => Some(subject.kind().cast(Value::Char(s.into()), subject)),
        DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Xml(_)
        | DataType::Lob { kind: LobKind::Binary, .. }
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
        | DataType::Distinct(_) => None,
    }
}

/// [ISO/IEC 9075:1992 §11.5 GR2] The default value of each column of
/// `desc`, for a statement run under `user`, as store assignment gives it
/// to the column [§9.2].
///
/// # Errors
///
/// SQLSTATE 22001 if the authorization identifier is longer than a column
/// whose default it is.
pub(super) fn default_row(desc: &TableDesc, user: Principal<'_>, now: Now) -> Result<Row> {
    desc.columns.iter().map(|c| default_value(c, user, now)).collect()
}

/// The default value of column `c`, as `default_row` gives it.
///
/// # Errors
///
/// As `default_row`.
pub(super) fn default_value(c: &ColumnDesc, user: Principal<'_>, now: Now) -> Result<Value> {
    assign(c.default_value(user, now.into()), &c.data_type, "ISO/IEC 9075:1992 §11.5 GR2")
}

impl State {
    /// [ISO/IEC 9075:1992 §11.12] Alters column `column` of base table `qn`,
    /// written at `at`, as `action` says. It is given a default \[§11.13
    /// GR2\], or its default is dropped \[§11.14 GR1\], or it is altered as
    /// an identity column or a generated column is (`db/alter/identity.rs`),
    /// a restart's epoch taken from `epochs`. Its descriptor alone changes.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if the table has no such column [§11.12 SR3], the
    /// default does not suit it [§11.5 SR3], it has none to drop [§11.14
    /// SR2], or the action is not of the column [ISO/IEC 9075-2:2023 §11.12
    /// SR6 to SR9].
    pub(super) fn alter_column(
        &mut self,
        (qn, zone): (&QualifiedName, i16),
        (column, at): (&str, usize),
        (action, epochs): (&AlterColumnAction, &mut Epochs),
    ) -> Result<()> {
        let mut desc = self.base_table(qn)?;
        let c = desc
            .columns
            .iter_mut()
            .find(|c| c.name == column)
            .ok_or_else(|| rule(format!("[ISO/IEC 9075:1992 §11.12 SR3] {qn} has no column {column}")))?;
        let defaulted = matches!(action, AlterColumnAction::SetDefault(_) | AlterColumnAction::DropDefault);
        // [ISO/IEC 9075-2:2023 §11.12 SR6] An identity column's identity alone is altered.
        if defaulted && c.identity().is_some() {
            let msg = format!("[ISO/IEC 9075-2:2023 §11.12 SR6] column {column} of {qn} is an identity column, so it has no default");
            return Err(rule(msg).or_at(at));
        }
        match action {
            AlterColumnAction::SetDefault(o) => {
                // [ISO/IEC 9075-2:2023 §11.12 SR9] Not of a generated
                // column, nor of a system-time period column.
                if c.generation().is_some() || c.system_time().is_some() {
                    let msg = format!(
                        "[ISO/IEC 9075-2:2023 §11.12 SR9] column {column} of {qn} is a generated or system-time period column, so it has no default"
                    );
                    return Err(rule(msg));
                }
                c.default = Some(default_of(&c.data_type, o, zone)?);
            }
            AlterColumnAction::DropDefault => {
                if c.default.is_none() {
                    return Err(rule(format!("[ISO/IEC 9075:1992 §11.14 SR2] column {column} of {qn} has no default to drop")));
                }
                c.default = None;
            }
            AlterColumnAction::Identity { .. } | AlterColumnAction::DropIdentity | AlterColumnAction::DropExpression => {
                self.alter_generation((qn, c), (action, at), epochs)?;
            }
            AlterColumnAction::AddScope(_)
            | AlterColumnAction::DropScope(_)
            | AlterColumnAction::Rename(_)
            | AlterColumnAction::SetNotNull
            | AlterColumnAction::DropNotNull
            | AlterColumnAction::SetDataType(_) => {
                return Err(crate::db::api(
                    "[DESIGN] a scope is altered by db/alter/scope.rs, a name by db/alter/rename.rs, a NOT NULL by db/alter/nullability.rs, a type by db/alter/retype.rs",
                ));
            }
        }
        let family = self.family_restarted(&desc, column, action)?;
        let mut catalog = self.catalog.duplicate();
        catalog.replace_table(desc);
        for sub in family {
            catalog.replace_table(sub);
        }
        self.catalog = Arc::from(catalog);
        Ok(())
    }
}
