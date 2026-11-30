//! Abstract syntax of SQL-invoked routines [ISO/IEC 9075-2:2023 §11.60,
//! §11.62, §10.6, §16.1, §16.2] (Feature T321). It covers CREATE FUNCTION
//! and CREATE PROCEDURE of an SQL routine body, the `<specific routine
//! designator>` DROP and GRANT name one by, CALL and RETURN.

use super::{ParameterType, RoutineBody, TableName, TypeName, ValueExpression};

/// [ISO/IEC 9075-2:2023 §11.60] Whether an `<SQL-invoked routine>` is a
/// `<schema procedure>` or a `<schema function>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineKind {
    /// CREATE FUNCTION, an SQL-invoked function, invoked by a `<routine
    /// invocation>` that is a value expression [§4.35.1].
    Function,
    /// CREATE PROCEDURE, an SQL-invoked procedure, invoked by CALL.
    Procedure,
}

/// [ISO/IEC 9075-2:2023 §10.6] `<routine type>` ::= ROUTINE | FUNCTION |
/// PROCEDURE. It says which routines a `<specific routine designator>` may name
/// \[SR4\].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineType {
    /// ROUTINE, a function or a procedure.
    Routine,
    /// FUNCTION, a regular function.
    Function,
    /// PROCEDURE, a procedure.
    Procedure,
    /// [ISO/IEC 9075-2:2023 §10.6] \[INSTANCE | STATIC | CONSTRUCTOR\]
    /// METHOD, an SQL-invoked method of its kind.
    Method(super::MethodKind),
}

/// [ISO/IEC 9075-2:2023 §10.6] `<specific routine designator>` ::=
/// SPECIFIC `<routine type>` `<specific name>` | `<routine type>`
/// `<member name>`, its `<data type list>` if written.
#[derive(Debug, Clone)]
pub struct RoutineDesignator {
    /// Which routines it may name.
    pub routine_type: RoutineType,
    /// SPECIFIC was written, so `name` is a `<specific name>`.
    pub specific: bool,
    /// The `<specific name>` or the `<schema qualified routine name>`.
    pub name: TableName,
    /// The `<data type list>`, if written.
    pub parameters: Option<Vec<TypeName>>,
    /// Of a method, FOR `<schema-resolved user-defined type name>`.
    pub udt: Option<TableName>,
}

/// [ISO/IEC 9075-2:2023 §11.60] `<parameter mode>` ::= IN | OUT | INOUT
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterMode {
    /// IN, an input parameter \[SR16e i\], as one of no mode is \[SR16d\].
    In,
    /// OUT, an output parameter \[SR16e ii\].
    Out,
    /// INOUT, both \[SR16e iii\].
    InOut,
}

impl ParameterMode {
    /// Its key word, as PARAMETER_MODE [§23.1 GR4q] and the Information
    /// Schema show it.
    pub const fn name(self) -> &'static str {
        match self {
            ParameterMode::In => "IN",
            ParameterMode::Out => "OUT",
            ParameterMode::InOut => "INOUT",
        }
    }

    /// [ISO/IEC 9075-2:2023 §20.10 GR7e iv, Table 33] Its code, as an item
    /// descriptor area's PARAMETER_MODE gives it. It is 1 of IN, 2 of
    /// INOUT and 4 of OUT.
    pub const fn code(self) -> u8 {
        match self {
            ParameterMode::In => 1,
            ParameterMode::InOut => 2,
            ParameterMode::Out => 4,
        }
    }

    /// The mode whose code [Table 33] is `code`, if one's is.
    pub const fn of_code(code: u8) -> Option<ParameterMode> {
        match code {
            1 => Some(ParameterMode::In),
            2 => Some(ParameterMode::InOut),
            4 => Some(ParameterMode::Out),
            _ => None,
        }
    }
}

/// [ISO/IEC 9075-2:2023 §11.60] `<SQL parameter declaration>` ::=
/// \[`<parameter mode>`\] `<SQL parameter name>` `<parameter type>`
/// \[DEFAULT `<parameter default>`\]
#[derive(Debug, Clone)]
pub struct ParameterDeclaration {
    /// The `<parameter mode>`, if written.
    pub mode: Option<ParameterMode>,
    /// The `<SQL parameter name>`, which an SQL routine names every
    /// parameter by \[SR14\].
    pub name: String,
    /// The `<parameter type>`.
    pub data_type: ParameterType,
    /// Its `<parameter default>`, if a procedure's parameter has one
    /// (Features T522 and T523).
    pub default: Option<ParameterDefault>,
    /// Where it is written.
    pub at: usize,
}

/// [ISO/IEC 9075-2:2023 §11.60] A `<parameter default>` of a procedure's
/// parameter. It is a `<value expression>`, or NULL, a `<contextually typed
/// value specification>`.
#[derive(Debug, Clone)]
pub struct ParameterDefault {
    /// The value, a `SqlArgument::Value` or `SqlArgument::Null`.
    pub value: SqlArgument,
    /// Its text as written, which the routine descriptor keeps [GR3c vi].
    pub text: String,
}

/// [ISO/IEC 9075-2:2023 §11.60] `<SQL-data access indication>`, of which
/// an SQL routine has one \[SR9g\], NO SQL refused \[SR9m ii\].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataAccess {
    /// CONTAINS SQL, possibly contains SQL, neither reading nor modifying
    /// SQL-data.
    Contains,
    /// READS SQL DATA, possibly reads SQL-data.
    Reads,
    /// MODIFIES SQL DATA, possibly modifies SQL-data.
    Modifies,
}

/// [ISO/IEC 9075-2:2023 §11.60] `<SQL-invoked routine>` of an SQL routine, written
/// CREATE {PROCEDURE | FUNCTION} `<schema qualified routine name>` (
/// \[`<SQL parameter declaration>` \[{, ...}...\]\] ) \[RETURNS `<data
/// type>`\] `<routine characteristics>` `<SQL procedure statement>`
#[derive(Debug, Clone)]
pub struct RoutineDefinition {
    /// FUNCTION or PROCEDURE.
    pub kind: RoutineKind,
    /// The `<schema qualified routine name>`.
    pub name: TableName,
    /// The `<SQL parameter declaration>`s, in order.
    pub parameters: Vec<ParameterDeclaration>,
    /// Of a function, the `<returns data type>`; none of a polymorphic
    /// table function's `<returns table type>`, which its body has.
    pub returns: Option<TypeName>,
    /// The `<specific name>` of SPECIFIC, if written.
    pub specific: Option<TableName>,
    /// DETERMINISTIC was written; NOT DETERMINISTIC is the default
    /// \[SR9e\].
    pub deterministic: bool,
    /// The `<SQL-data access indication>`.
    pub access: DataAccess,
    /// RETURNS NULL ON NULL INPUT was written, so it is a null-call
    /// function. CALLED ON NULL INPUT is the default \[SR9f ii\].
    pub null_call: bool,
    /// [ISO/IEC 9075-2:2023 §11.60 SR9k, GR3k] Whether a procedure's NEW
    /// SAVEPOINT LEVEL was written, OLD SAVEPOINT LEVEL being the default.
    pub new_savepoint_level: bool,
    /// Its `<routine body>`. It is the `<SQL procedure statement>` of its
    /// `<SQL routine body>`, or a polymorphic table function's.
    pub body: RoutineBody,
    /// \[DESIGN\] The `<SQL-invoked routine>` as written, alone even in a
    /// `<schema definition>`. The routine descriptor keeps it, to read its
    /// body again.
    pub text: String,
    /// The `<SQL routine body>` as written, which the Information Schema
    /// shows.
    pub body_text: String,
    /// \[EXTENSION\] Of a distance function of VECTOR, what it declares
    /// more (CREATE VECTOR DISTANCE FUNCTION, RULES.md D93).
    pub distance: Option<Box<crate::catalog::DistanceDesc>>,
}

/// [ISO/IEC 9075-2:2023 §10.4] `<SQL argument>` of a CALL. It is a value
/// expression, a target specification of an OUT or INOUT parameter, as
/// the binder finds by its parameter's mode, or a `<contextually typed
/// value specification>`.
#[derive(Debug, Clone)]
pub enum SqlArgument {
    /// A `<value expression>`, or a `<target specification>` written as
    /// one.
    Value(ValueExpression),
    /// DEFAULT, where it is written.
    Default(usize),
    /// NULL, where it is written.
    Null(usize),
}

/// [ISO/IEC 9075-2:2023 §16.1] `<call statement>` ::= CALL `<routine
/// invocation>`
#[derive(Debug, Clone)]
pub struct CallStatement {
    /// The `<routine name>`.
    pub name: TableName,
    /// The `<SQL argument>`s, in order.
    pub arguments: Vec<SqlArgument>,
    /// Of each argument, the `<SQL parameter name>` of its `<named
    /// argument specification>`, if it is one (Feature T521).
    pub names: Vec<Option<String>>,
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e ii] Of each argument, the numbers
    /// of the `<dynamic parameter specification>`s it simply contains, in
    /// the order written.
    pub dynamic: Vec<Vec<usize>>,
}

/// [ISO/IEC 9075-2:2023 §16.2] `<return statement>` ::= RETURN `<return
/// value>`, `<return value>` ::= `<value expression>` | NULL
#[derive(Debug, Clone)]
pub struct ReturnStatement {
    /// The `<value expression>`; none for NULL, a null of the function's
    /// result type \[SR2\].
    pub value: Option<ValueExpression>,
    /// Where RETURN is written.
    pub at: usize,
}
