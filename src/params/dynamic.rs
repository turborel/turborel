//! \[EXTENSION\] [ISO/IEC 9075:1992 §6.2, §17.6, §17.9] The `<dynamic
//! parameter specification>`s of a prepared statement. Each `?`'s type is
//! deduced from where it stands as the statement is bound [§17.6 GR5].
//! As the statement is executed, its value is cast to that type [§17.9
//! GR5].
//!
//! A `?` in a string context takes CHARACTER VARYING of the longest length,
//! `MAX_CHARACTER_LENGTH` [§17.6 GR5b-d], and its value, cast to it, is kept
//! as given, not padded. So does a `?` compared with a string, or whose
//! type §9.5 combines with one, as in IN, BETWEEN, CASE and COALESCE, and a
//! binary string's takes BINARY VARYING of the longest length, so its value
//! is compared or combined whole and never cut to the other operand's
//! length (RULES.md D3360). No `?` takes a string type of length 0
//! (RULES.md D3362). A value its type cuts, at an assigned site or past
//! the longest length, is cast as CAST casts it, with the warning 01004
//! (RULES.md D391, D3361).
//!
//! A statement bound to be kept between executions (RULES.md D45) binds
//! each `?` its context types as a slot (`Expr::Dynamic`), whose value is
//! filled as each execution begins (`logical/dynamic.rs`). A binding that
//! reads a value otherwise, such as a `?`'s or the statement's instant,
//! holds it, and is not kept.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use super::Params;
use crate::ast::{ParameterMode, TableName};
use crate::error::{Code, Result, SqlError, SqlState, fail_with};
use crate::lexer::Lexed;
use crate::parser::Parser;
use crate::value::cast_warned;
use crate::value::{CharUnits, DataType, MAX_BINARY_LENGTH, MAX_CHARACTER_LENGTH, Value};

/// [ISO/IEC 9075:1992 §17.6 GR5] The type a `?` takes from its context.
#[derive(Debug, Clone, PartialEq)]
pub enum ParameterType {
    /// The data type of another operand, a column, or a CAST's target.
    Of(DataType),
    /// CHARACTER VARYING of the longest length, of a string context.
    Varying,
}

impl ParameterType {
    /// The data type it is described as.
    pub fn data_type(self) -> DataType {
        match self {
            ParameterType::Of(t) => t,
            ParameterType::Varying => DataType::Varying { length: MAX_CHARACTER_LENGTH, units: CharUnits::Characters },
        }
    }

    /// \[DESIGN\] (RULES.md D3360) The type a `?` takes where it is
    /// compared with values of type `t`, or where §9.5 combines its type
    /// with `t` [ISO/IEC 9075-2:2023 §20.7 GR5a xvi to xviii, xix 1 B, xxi to
    /// xxiii]. A character string type is CHARACTER VARYING of the longest
    /// length, in its units, as [GR5a xxv 2 A] gives a `?` of LIKE, and
    /// a binary string type is BINARY VARYING of the longest length. Any
    /// other is `t`. So a value is compared whole, never cut to a shorter
    /// operand's length first, and '' or X'' gives no type of length 0.
    /// Character strings compare as if the shorter were padded with spaces
    /// [§8.2 GR3b], so the wider type changes no comparison. Binary strings
    /// are not padded [§8.2 GR5c, IA219], so a `?` beside a BINARY column
    /// compares as a binary literal of its octets does.
    pub fn compared(t: DataType) -> ParameterType {
        ParameterType::Of(compared_type(t))
    }

    /// \[DESIGN\] (RULES.md D3362) It, unless it is a string type of length
    /// 0, which no `?` takes, and which is the type `compared` gives
    /// instead. No column, parameter or CAST is of one, but a literal '' or
    /// X'' is, so a context that gives a `?` a literal's type cannot give
    /// it a length its value could only be cut to.
    fn sized(self) -> ParameterType {
        match self {
            ParameterType::Of(t) => {
                if empty(&t) {
                    ParameterType::compared(t)
                } else {
                    ParameterType::Of(t)
                }
            }
            ParameterType::Varying => ParameterType::Varying,
        }
    }
}

/// [ISO/IEC 9075-2:2023 §20.7 GR5a] (RULES.md D3360) The data type
/// `ParameterType::compared` gives of `t`.
pub(crate) fn compared_type(t: DataType) -> DataType {
    match t {
        DataType::Character { units, .. } | DataType::Varying { units, .. } => DataType::Varying { length: MAX_CHARACTER_LENGTH, units },
        DataType::VarBinary { .. } | DataType::Binary { .. } => DataType::VarBinary { length: MAX_BINARY_LENGTH },
        DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Lob { .. }
        | DataType::Boolean
        | DataType::Date
        | DataType::Time { .. }
        | DataType::Timestamp { .. }
        | DataType::Interval(_)
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Row(_)
        | DataType::Distinct(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Json
        | DataType::Xml(_)
        | DataType::Extension(_) => t,
    }
}

/// Whether `t` is a character or binary string type of length 0, the type
/// of the literal '' or X'' [ISO/IEC 9075-2:2023 §5.3 SR17, SR20, NOTE 129].
fn empty(t: &DataType) -> bool {
    matches!(
        t,
        DataType::Character { length: 0, .. }
            | DataType::Varying { length: 0, .. }
            | DataType::Binary { length: 0 }
            | DataType::VarBinary { length: 0 }
    )
}

/// [ISO/IEC 9075-2:2023 §20.10 GR7] (RULES.md D977) A `<dynamic parameter
/// specification>` of a prepared statement, as DESCRIBE describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct DynamicParameter {
    /// Its type, taken from where it stands [ISO/IEC 9075:1992 §17.6 GR5].
    pub data_type: ParameterType,
    /// Of a CALL, the mode of the parameter of the procedure whose argument
    /// holds it [GR7e iv]. An execution gives a value for an IN or INOUT
    /// one, and gives back the value of an OUT or INOUT one. It is IN of
    /// any other statement's.
    pub mode: ParameterMode,
    /// Of a CALL of an SQL-invoked procedure, the ordinal position of that
    /// parameter, from 1 [GR7e v], and none of another statement's.
    pub ordinal: Option<u32>,
}

impl DynamicParameter {
    /// An input one, of `data_type`, of no procedure's parameter.
    pub fn input(data_type: ParameterType) -> DynamicParameter {
        DynamicParameter { data_type, mode: ParameterMode::In, ordinal: None }
    }
}

/// The dynamic parameters of a statement being bound.
#[derive(Debug, Clone, Default)]
pub(crate) struct Dynamic {
    /// Their values, as the statement is executed; none as it is prepared.
    /// Shared with the plans an execution opens, which read them as
    /// slots (RULES.md D610). A value set while such a plan is open copies
    /// them.
    values: Option<Arc<[Value]>>,
    /// Each one's type, once its context gave it one.
    types: RefCell<Vec<Option<ParameterType>>>,
    /// Whether each typed `?` is bound as a slot, to be kept.
    slots: bool,
    /// Whether the binding holds a value it read, such as a `?`'s other
    /// than as a slot, or the statement's instant (`Clocked`).
    held: Cell<bool>,
    /// Whether the statement's instant binds as a slot past the `?`s, each
    /// execution's (`clock_slot`, RULES.md D613), and whether one did.
    clock: Option<Cell<bool>>,
    /// [§17.19 SR1, §17.20 SR1] Of a positioned DELETE or UPDATE that
    /// names no table, the table of its cursor.
    implicit: Option<TableName>,
}

impl Dynamic {
    /// Its values, to change where they are. They are copied first if a
    /// plan an execution opened still reads them (RULES.md D610).
    pub(super) fn values_mut(&mut self) -> Option<&mut [Value]> {
        self.values.as_mut().map(Arc::make_mut)
    }
}

/// [ISO/IEC 9075:1992 §17.6 GR4] A `?` where its context gives it no type
/// (SQLSTATE 42000).
fn untyped() -> SqlError {
    SqlError::new(
        Code::SyntaxRule,
        "[ISO/IEC 9075:1992 §17.6 GR4] a <dynamic parameter specification> here takes no type from where it stands",
    )
}

/// [ISO/IEC 9075:1992 §17.9 GR5f, g] `value`, a dynamic parameter's, cast
/// to `to`'s data type, that type, and the warning the cast raises
/// [ISO/IEC 9075-2:2023 §20.11 GR6c ii 2 B], 01004 of a string cut to
/// the type's length [§6.13 GR11d ii, GR12d ii, GR13] (RULES.md D391).
///
/// # Errors
///
/// CAST's, and \[DESIGN\] (RULES.md D3365) 07006 of a string longer than
/// the longest of its kind cast to a type of that kind. No type of the
/// implementation is its source type, so the CAST does not conform to its
/// Syntax Rules [§20.11 GR6c ii 2 A, IL006, IL007], and it is never cut to
/// the longest length and compared.
pub(crate) fn conformed(value: Value, to: &DataType) -> Result<(Value, Option<SqlState>)> {
    if beyond_longest(&value, to) {
        return fail_with(
            Code::Dynamic,
            SqlState::RESTRICTED_DATA_TYPE,
            format!("[ISO/IEC 9075-2:2023 §20.11 GR6c ii 2 A] a dynamic parameter's value is longer than any type of {to}'s kind"),
        );
    }
    cast_warned(value, to)
}

/// Whether `value` is a character string longer than `MAX_CHARACTER_LENGTH`
/// in the units of `to`, a character string type, or a binary string
/// longer than `MAX_BINARY_LENGTH` and `to` a binary string type.
fn beyond_longest(value: &Value, to: &DataType) -> bool {
    let longest = usize::try_from(MAX_CHARACTER_LENGTH).unwrap_or(usize::MAX);
    if let (Value::Char(s), DataType::Character { units, .. } | DataType::Varying { units, .. }) = (value, to) {
        // Its octets are at least its characters, which are counted only
        // past the longest.
        return s.len() > longest
            && match units {
                CharUnits::Characters => s.as_str().chars().count() > longest,
                CharUnits::Octets => true,
            };
    }
    if let (Value::Binary(b), DataType::Binary { .. } | DataType::VarBinary { .. }) = (value, to) {
        return b.len() > MAX_BINARY_LENGTH;
    }
    false
}

impl Params {
    /// The parameters of a statement being prepared, with `count` dynamic
    /// parameters, their types still to be deduced.
    pub(crate) fn preparing(count: usize) -> Params {
        let types = RefCell::new(vec![None; count]);
        Params {
            dynamic: Some(Dynamic { values: None, types, slots: false, held: Cell::new(false), clock: None, implicit: None }),
            ..Params::default()
        }
    }

    /// \[EXTENSION\] (RULES.md D3572) The parameters of a text EXPLAIN
    /// shows the plan of, which writes `count` dynamic parameters and gives
    /// no value for them. Each `?` its context types binds as a slot, as a
    /// statement kept between executions binds it, so its plan shows it as
    /// `?` and holds no value. A slot's value, read only where a plan cannot
    /// do without one, is the null value.
    pub(crate) fn explaining(count: usize) -> Params {
        Params {
            dynamic: Some(Dynamic {
                values: Some(vec![Value::Null; count].into()),
                types: RefCell::new(vec![None; count]),
                slots: true,
                held: Cell::new(false),
                clock: None,
                implicit: None,
            }),
            ..Params::default()
        }
    }

    /// Whether these are the parameters of a statement prepared or
    /// executed, which gives its `?`s.
    pub(crate) fn has_dynamic(&self) -> bool {
        self.dynamic.is_some()
    }

    /// The parameters of a prepared statement being executed with `values`,
    /// one for each of its dynamic parameters.
    pub(crate) fn executing(values: Vec<Value>) -> Params {
        let types = RefCell::new(vec![None; values.len()]);
        Params {
            dynamic: Some(Dynamic {
                values: Some(values.into()),
                types,
                slots: false,
                held: Cell::new(false),
                clock: None,
                implicit: None,
            }),
            ..Params::default()
        }
    }

    /// These parameters, of a prepared statement being executed, for
    /// binding it to be kept, so each typed `?` is a slot.
    pub(crate) fn keeping(&self) -> Params {
        let values = self.dynamic_values().to_vec();
        let types = RefCell::new(vec![None; values.len()]);
        let implicit = self.dynamic.as_ref().and_then(|d| d.implicit.clone());
        Params {
            dynamic: Some(Dynamic { values: Some(values.into()), types, slots: true, held: Cell::new(false), clock: None, implicit }),
            transitions: self.transitions.clone(),
            routine: self.routine.clone(),
            execution: self.execution,
            xml: self.xml.clone(),
            ..Params::default()
        }
    }

    /// The values of its dynamic parameters, as given, and none as a
    /// statement is prepared.
    pub(crate) fn dynamic_values(&self) -> &[Value] {
        self.dynamic.as_ref().and_then(|d| d.values.as_deref()).unwrap_or_default()
    }

    /// The values of its dynamic parameters, shared, for a kept plan to
    /// read as its slots (RULES.md D610), and none as a statement is
    /// prepared.
    pub(crate) fn dynamic_slots(&self) -> Option<Arc<[Value]>> {
        self.dynamic.as_ref().and_then(|d| d.values.clone())
    }

    /// Makes `value` the value of its `index`-th dynamic parameter.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it has no such parameter.
    pub(crate) fn set_dynamic(&mut self, index: usize, value: Value) -> Result<()> {
        let slot = self.dynamic.as_mut().and_then(|d| d.values.as_mut()).and_then(|v| Arc::make_mut(v).get_mut(index));
        let slot = slot.ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] there is no dynamic value {index}")))?;
        *slot = value;
        Ok(())
    }

    /// Whether each typed `?` binds as a slot (`keeping`).
    pub(crate) fn slots(&self) -> bool {
        self.dynamic.as_ref().is_some_and(|d| d.slots)
    }

    /// Where a binding to be kept notes a value it holds (`Clocked`).
    pub(crate) fn noted(&self) -> Option<&Cell<bool>> {
        self.dynamic.as_ref().filter(|d| d.slots).map(|d| &d.held)
    }

    /// Whether the binding holds a value it read, so is not kept.
    pub(crate) fn held(&self) -> bool {
        self.dynamic.as_ref().is_some_and(|d| d.held.get())
    }

    /// `keeping`, of a statement whose each execution gives its kept plan
    /// the statement's instant as a slot past its `?`s (`clock_slot`).
    pub(crate) fn keeping_clocked(&self) -> Params {
        let mut kept = self.keeping();
        if let Some(dynamic) = kept.dynamic.as_mut() {
            dynamic.clock = Some(Cell::new(false));
        }
        kept
    }

    /// [ISO/IEC 9075:1992 §6.8 GR3] The slot the statement's instant binds
    /// as, if its binding is to be kept with one (`keeping_clocked`). It is
    /// the one past its `?`s, filled at each execution (RULES.md D613), and
    /// the read is noted (`clocked`).
    pub(crate) fn clock_slot(&self) -> Option<usize> {
        let dynamic = self.dynamic.as_ref()?;
        let clock = dynamic.clock.as_ref()?;
        clock.set(true);
        Some(dynamic.values.as_deref().map_or(0, <[Value]>::len))
    }

    /// Whether its binding read the statement's instant as a slot.
    pub(crate) fn clocked(&self) -> bool {
        self.dynamic.as_ref().and_then(|d| d.clock.as_ref()).is_some_and(Cell::get)
    }

    /// These parameters, of a positioned DELETE or UPDATE prepared that
    /// names no table, whose cursor's table is `implicit` [§17.19 SR1,
    /// §17.20 SR1]. The parser of its text takes it.
    #[must_use]
    pub(crate) fn implying(mut self, implicit: Option<TableName>) -> Params {
        if let Some(dynamic) = self.dynamic.as_mut() {
            dynamic.implicit = implicit;
        }
        self
    }

    /// A parser of a statement with these parameters, lexed as `lexed`. One
    /// being prepared or executed takes `<dynamic parameter
    /// specification>`s [§6.2 SR2], and any other its procedure's
    /// `<parameter name>`s. Its names are in `catalog`
    /// (`Parser::in_catalog`).
    pub(crate) fn parser(&self, lexed: Lexed, extensions: bool, catalog: &str) -> Parser {
        let parser = if let Some(dynamic) = &self.dynamic {
            Parser::prepare_lexed(lexed, extensions).implying(dynamic.implicit.clone())
        } else {
            Parser::of_lexed(lexed, extensions, self.names())
        };
        parser.in_catalog(catalog)
    }

    /// The type each dynamic parameter took, in order, and none for one not
    /// bound.
    pub(crate) fn dynamic_types(&self) -> Vec<Option<ParameterType>> {
        self.dynamic.as_ref().map(|d| d.types.borrow().clone()).unwrap_or_default()
    }

    /// The value of the `index`-th dynamic parameter, of the type `taken`
    /// that its context gives it. It is null of that type as the statement
    /// is prepared, and its value cast to it as it is executed.
    ///
    /// # Errors
    ///
    /// SQLSTATE 42000 if its context gives it no type [§17.6 GR4], or there
    /// is no such parameter. CAST's [§17.9 GR5f].
    pub(crate) fn dynamic_value(&self, index: usize, taken: Option<ParameterType>) -> Result<(Value, DataType)> {
        if let Some(read) = self.noted() {
            read.set(true);
        }
        self.dynamic_typed(index, taken)
    }

    /// `dynamic_value`, of a `?` its context types, bound as a slot if
    /// they are `slots`, so its value is not held.
    ///
    /// # Errors
    ///
    /// As `dynamic_value`.
    pub(crate) fn dynamic_typed(&self, index: usize, taken: Option<ParameterType>) -> Result<(Value, DataType)> {
        self.dynamic_warned(index, taken).map(|(value, t, _)| (value, t))
    }

    /// `dynamic_typed`, and the warning its value's cast raises.
    ///
    /// # Errors
    ///
    /// As `dynamic_value`.
    pub(crate) fn dynamic_warned(&self, index: usize, taken: Option<ParameterType>) -> Result<(Value, DataType, Option<SqlState>)> {
        let (Some(dynamic), Some(to)) = (&self.dynamic, taken) else { return Err(untyped()) };
        let to = to.sized();
        if let Some(slot) = dynamic.types.borrow_mut().get_mut(index) {
            *slot = Some(to.clone());
        }
        let t = to.data_type();
        let Some(values) = &dynamic.values else { return Ok((Value::Null, t, None)) };
        let value = values.get(index).cloned().ok_or_else(untyped)?;
        let (value, warning) = conformed(value, &t)?;
        Ok((value, t, warning))
    }
}

#[cfg(test)]
mod tests;
