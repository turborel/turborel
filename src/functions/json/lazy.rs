//! [ISO/IEC 9075-2:2023 §9.48 GR4c iii, GR5d] The functions that let a
//! DEFAULT of JSON_VALUE be evaluated only when its behavior is taken.
//!
//! §9.48 evaluates `CAST (VE AS DT)` of a DEFAULT's `<value expression>`
//! VE only if the sequence is empty, of ON EMPTY, or an exception
//! condition was raised, of ON ERROR. A call's arguments are all
//! evaluated before it is called. So a DEFAULT that may raise an exception
//! is not an argument. The binder makes the operator one call given its
//! statement, which evaluates VE only when its behavior is taken
//! (`JsonValueOnce`), or, of a VE with a subquery or a routine's
//! invocation, a CASE (`binder/json/lazy.rs`) of which behavior is taken
//! (`JsonValueTaken`), whose branches evaluate VE, and whose path is
//! evaluated again in the branch of a row that takes no DEFAULT (RULES.md
//! D84). A DEFAULT that cannot raise is still an argument, evaluated every
//! row, since no row could tell. So is one that draws a sequence's value,
//! which §6.14 draws of every row.

use super::{JsonCall, ValueSlot, arity};
use crate::error::Result;
use crate::exec::{NoSubqueries, Subqueries, eval, warn};
use crate::functions::ScalarFunction;
use crate::json::{CommonSyntax, Taken, ValueBehavior, is_exception, json_value_taken};
use crate::logical::Expr;
use crate::params::ParameterType;
use crate::storage::Row;
use crate::value::{DataType, Decimal, SMALLINT_PRECISION, Spelled, Value, cast_warned};

// [DESIGN] What `JsonValueTaken` gives of each behavior taken.
/// The value the operator's rules give, a NULL behavior's among them.
pub const TAKEN_VALUE: i128 = 0;
/// DEFAULT ON EMPTY.
pub const TAKEN_EMPTY: i128 = 1;
/// DEFAULT ON ERROR.
pub const TAKEN_ERROR: i128 = 2;

/// The SMALLINT `JsonValueTaken` returns.
const SMALLINT: DataType = DataType::Exact { precision: SMALLINT_PRECISION, scale: 0, spelled: Spelled::Smallint };

/// [§6.28 GR, §9.48] Which behavior a JSON_VALUE takes, as `TAKEN_VALUE`,
/// `TAKEN_EMPTY` or `TAKEN_ERROR`. Its arguments are the operator's context
/// item and PASSING arguments. A DEFAULT's value is none of them.
pub struct JsonValueTaken {
    /// What it shows as its name. It is the operator's, marked TAKEN.
    label: String,
    /// The operator, with its path, arguments and clauses. ON EMPTY and ON
    /// ERROR are each `ValueSlot::Default` if written so.
    call: JsonCall,
}

impl JsonValueTaken {
    /// Which behavior `call`, a JSON_VALUE, takes.
    pub fn new(call: JsonCall) -> JsonValueTaken {
        JsonValueTaken { label: format!("{} TAKEN", call.label), call }
    }
}

/// The behavior of `slot` without its DEFAULT's value, which
/// `json_value_taken` does not read.
fn unvalued(slot: ValueSlot) -> ValueBehavior {
    match slot {
        ValueSlot::Error => ValueBehavior::Error,
        ValueSlot::Null => ValueBehavior::Null,
        ValueSlot::Default => ValueBehavior::Default(Value::Null),
    }
}

impl ScalarFunction for JsonValueTaken {
    fn name(&self) -> &str {
        &self.label
    }
    fn return_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(SMALLINT)
    }
    /// As the operator types them, of no DEFAULT.
    fn parameter_type(&self, position: usize, args: &[Option<DataType>]) -> Option<ParameterType> {
        let arguments = self.call.passing.len();
        if position > arguments {
            return None;
        }
        self.call.parameter_type(position, args)
    }
    fn call(&self, args: &[Value]) -> Result<Value> {
        let (context, values) = args.split_first().ok_or_else(arity)?;
        let passing = self.call.passing_of(values)?;
        let common = CommonSyntax { context, path: &self.call.path, passing: &passing };
        let super::JsonOperation::Value { returning, on_empty, on_error } = &self.call.operation else { return Err(arity()) };
        let taken = json_value_taken(&common, returning, &unvalued(*on_empty), &unvalued(*on_error))?;
        let code = match taken {
            Taken::Value(_) => TAKEN_VALUE,
            Taken::EmptyDefault => TAKEN_EMPTY,
            Taken::ErrorDefault => TAKEN_ERROR,
        };
        Ok(Value::Exact(Decimal::new(code, 0)))
    }
}

/// [§9.48 GR4c iii, GR5d] A DEFAULT's `<value expression>` VE, over the
/// values its call reads past the operator's operands, `Expr::Column(k)`
/// the k-th of them, and `CAST (VE AS DT)` over VE's value, `Expr::Column(0)`.
pub struct Defaulted {
    /// VE.
    pub value: Expr,
    /// Its cast to the returned type.
    pub cast: Expr,
}

/// [§6.28 GR, §9.48 GR4c iii, GR5d] JSON_VALUE of a DEFAULT that can raise,
/// its path evaluated once of each row. Its arguments are the operator's
/// context item and PASSING arguments, then the columns, outer references
/// and dynamic parameters its DEFAULTs read. A DEFAULT is evaluated only
/// when its behavior is taken, as it is given the statement.
pub struct JsonValueOnce {
    /// What it shows as its name. It is the operator's, with its DEFAULTs.
    label: String,
    /// The operator, ON EMPTY and ON ERROR each `ValueSlot::Default` if
    /// written so.
    call: JsonCall,
    /// The DEFAULT ON EMPTY, if one.
    empty: Option<Defaulted>,
    /// The DEFAULT ON ERROR, if one.
    error: Option<Defaulted>,
    /// Whether its DEFAULTs are deterministic, as the operator is.
    deterministic: bool,
}

impl JsonValueOnce {
    /// `call`, a JSON_VALUE, of the DEFAULTs `empty` and `error`, shown as
    /// `shown` says, and `deterministic` if they are.
    pub fn new(call: JsonCall, (empty, error): (Option<Defaulted>, Option<Defaulted>), shown: &str, deterministic: bool) -> JsonValueOnce {
        JsonValueOnce { label: format!("{} TAKEN ONCE {shown}", call.label), call, empty, error, deterministic }
    }

    /// The returned type and ON ERROR's behavior.
    fn clauses(&self) -> Result<(&DataType, ValueSlot)> {
        let super::JsonOperation::Value { returning, on_error, .. } = &self.call.operation else { return Err(arity()) };
        Ok((returning, *on_error))
    }

    /// [GR4c iii] The DEFAULT ON EMPTY's value cast. An exception condition
    /// of the cast is replaced as ON ERROR says. \[DESIGN\] One VE raises
    /// as it is evaluated is raised, as of the CASE (`binder/json/lazy.rs`).
    fn on_empty(&self, read: &Row, statement: &dyn Subqueries) -> Result<Value> {
        let (Some(empty), (returning, on_error)) = (&self.empty, self.clauses()?) else { return Err(arity()) };
        let raw = eval(&empty.value, read, statement)?;
        if on_error != ValueSlot::Error
            && let Err(error) = cast_warned(raw.clone(), returning)
        {
            if !is_exception(&error) {
                return Err(error);
            }
            return self.error.as_ref().map_or(Ok(Value::Null), |default| defaulted(default, read, statement));
        }
        eval(&empty.cast, &vec![raw], statement)
    }
}

/// [GR5d] `default`'s value cast, of which an exception is raised.
fn defaulted(default: &Defaulted, read: &Row, statement: &dyn Subqueries) -> Result<Value> {
    let raw = eval(&default.value, read, statement)?;
    eval(&default.cast, &vec![raw], statement)
}

impl ScalarFunction for JsonValueOnce {
    fn name(&self) -> &str {
        &self.label
    }
    fn return_type(&self, _args: &[DataType]) -> Result<DataType> {
        self.clauses().map(|(returning, _)| returning.clone())
    }
    /// As the operator types them. What a DEFAULT reads is typed already.
    fn parameter_type(&self, position: usize, args: &[Option<DataType>]) -> Option<ParameterType> {
        if position > self.call.passing.len() {
            return None;
        }
        self.call.parameter_type(position, args)
    }
    fn deterministic(&self) -> bool {
        self.deterministic
    }
    /// Of no statement, whose warnings are then lost.
    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_in_statement(args, &NoSubqueries)
    }
    fn in_statement(&self) -> bool {
        true
    }
    fn call_in_statement(&self, args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
        let (operands, read) = args.split_at_checked(self.call.passing.len().saturating_add(1)).ok_or_else(arity)?;
        let (context, values) = operands.split_first().ok_or_else(arity)?;
        let passing = self.call.passing_of(values)?;
        let common = CommonSyntax { context, path: &self.call.path, passing: &passing };
        let super::JsonOperation::Value { returning, on_empty, on_error } = &self.call.operation else { return Err(arity()) };
        match json_value_taken(&common, returning, &unvalued(*on_empty), &unvalued(*on_error))? {
            Taken::Value((value, warning)) => {
                if let Some(state) = warning {
                    warn(statement, state);
                }
                Ok(value)
            }
            Taken::EmptyDefault => self.on_empty(&read.to_vec(), statement),
            Taken::ErrorDefault => {
                self.error.as_ref().map_or_else(|| Err(arity()), |default| defaulted(default, &read.to_vec(), statement))
            }
        }
    }
}

/// [§9.48 GR4c iii] Whether `CAST (VE AS DT)` of a DEFAULT ON EMPTY's
/// value raises an exception condition, which ON ERROR then replaces. It
/// is BOOLEAN, of its one argument, VE's value.
pub struct JsonCastFails {
    /// What it shows as its name.
    label: String,
    /// DT, the returned type.
    to: DataType,
}

impl JsonCastFails {
    /// Whether a value's cast to `to` raises an exception condition.
    pub fn new(to: DataType) -> JsonCastFails {
        JsonCastFails { label: format!("JSON_VALUE DEFAULT CAST FAILS {to}"), to }
    }
}

impl ScalarFunction for JsonCastFails {
    fn name(&self) -> &str {
        &self.label
    }
    fn return_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }
    /// # Errors
    ///
    /// The cast's error if it is no exception condition.
    fn call(&self, args: &[Value]) -> Result<Value> {
        let [value] = args else { return Err(arity()) };
        match cast_warned(value.clone(), &self.to) {
            Ok(_) => Ok(Value::Bool(false)),
            Err(error) => {
                if is_exception(&error) {
                    Ok(Value::Bool(true))
                } else {
                    Err(error)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
