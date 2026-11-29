//! \[EXTENSION\] [ISO/IEC 9075:1992 §17] Dynamic SQL in SQL text, run by a
//! session (RULES.md D58): its prepared statements, cursors and SQL
//! descriptor areas, named as §5.4 names them. The session plays the part
//! of the `<module>` [§5.4 GR12, GR13]: a `<statement name>` and a LOCAL
//! extended name are of it, a GLOBAL one of the SQL-session, and each is
//! the session's own, kept until it is deallocated or the session ends
//! [§20.1 GR2b], across transactions [§17.6 GR10].
//!
//! The statements take their values from the procedure's parameters
//! (`Params`), as any statement `Session::execute` runs does. Direct SQL
//! has no parameters [§20.1 SR1], so there only the statements whose
//! operands may be `<literal>`s are of use.
//!
//! Prepared statements are in `dynamic/statements.rs`. Positioned
//! statements prepared are in `dynamic/positioned.rs`, and dynamic cursors
//! in `dynamic/cursors.rs`. SQL descriptor areas are in
//! `dynamic/descriptor.rs`, their statements in `dynamic/areas.rs`, and the
//! descriptors of nested types in `dynamic/nested.rs`. `<using clause>`s
//! are in `dynamic/using.rs`, and PTF descriptor areas in `dynamic/ptf.rs`.

use std::collections::HashMap;
use std::fmt;

use super::area::commands::{self, Command};
use super::{Completion, Prepared, Session, StatementContext};
use crate::ast::{DynamicName, DynamicStatement, ExecuteStatement, ExtendedName, Scope, TableName, ValueSpecification};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::lexer::{Tok, Token, lex};
use crate::params::Params;
use crate::value::Value;

mod areas;
mod cursors;
mod descriptor;
mod nested;
mod positioned;
pub(crate) mod ptf;
mod statements;
mod using;

pub(crate) use areas::{MAX_DESCRIPTORS, MAX_OCCURRENCES, Operands, get_from, set_into};
pub(crate) use cursors::declared_statement;
pub(crate) use descriptor::Descriptor;

/// [ISO/IEC 9075:1992 §5.4 SR14-SR16] The longest value of an extended
/// name or `<descriptor name>`, in octets.
const MAX_NAME_OCTETS: usize = 128;

/// [ISO/IEC 9075:1992 §5.4] The name of a prepared statement, a cursor or
/// an SQL descriptor area, in its scope. It is a `<statement name>` or
/// `<cursor name>`, of no `<scope option>`. Or it is an extended name, the
/// value of its `<simple value specification>` without leading or trailing
/// spaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    /// Its `<scope option>`, of an extended name.
    pub(crate) scope: Option<Scope>,
    /// The name.
    pub(crate) name: String,
}

impl Name {
    /// The `<cursor name>` or `<statement name>` `name`.
    pub(crate) fn plain(name: &str) -> Name {
        Name { scope: None, name: name.to_owned() }
    }
}

impl fmt::Display for Name {
    /// The name, of a local cursor its `<cursor name>` alone
    /// (`binder/psm.rs`, `cursor_key`).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name.split('\u{0}').next().unwrap_or_default())
    }
}

/// A session's dynamic SQL: its prepared statements and SQL descriptor
/// areas; its cursors are kept with the others (`SessionState::cursors`).
#[derive(Debug, Default)]
pub(super) struct DynamicState {
    /// Its prepared statements [§17.6 GR7].
    statements: HashMap<Name, Prepared>,
    /// Its SQL descriptor areas [§17.2 GR2].
    descriptors: HashMap<Name, Descriptor>,
    /// The cursor the prepared statement running changes a row through,
    /// which its `<cursor name>` names [§17.6 GR2]. It may be an extended
    /// cursor.
    pub(super) positioned: Option<Name>,
}

/// A dynamic SQL error (SQLCODE -921) of SQLSTATE `state` and message
/// `msg`.
pub(super) fn dynamic_error(state: SqlState, msg: String) -> SqlError {
    SqlError::new(Code::Dynamic, msg).with_state(state)
}

/// The value of `v`, a `<simple value specification>` that is a parameter
/// or a `<literal>`, and its type.
pub(super) fn value_of(session: &Session, v: &ValueSpecification, params: &Params) -> Result<(Value, crate::value::DataType)> {
    session.value_now(v, params, None)
}

/// The value of `v`, exact with scale 0, as `rule` says it is, as an
/// `i64`.
///
/// # Errors
///
/// SQLCODE -103 if it is not exact with scale 0. SQLSTATE 22003 if it is
/// past the range of a field (`field_whole`).
pub(super) fn whole(session: &Session, v: &ValueSpecification, params: &Params, rule: &str) -> Result<i64> {
    match value_of(session, v, params)? {
        (Value::Exact(d), crate::value::DataType::Exact { scale: 0, .. }) => field_whole(d.units),
        (_, _) => Err(SqlError::new(Code::SyntaxRule, format!("[ISO/IEC 9075:1992 {rule}] the value is exact numeric with scale 0"))),
    }
}

/// [ISO/IEC 9075:1992 §17.1] `units` as an exact numeric field of a
/// descriptor area holds it. The fields' precision is
/// implementation-defined. Here they are 64-bit binary integers.
///
/// # Errors
///
/// SQLSTATE 22003 if `units` is past that range.
pub(super) fn field_whole(units: i128) -> Result<i64> {
    i64::try_from(units).map_err(|_| {
        let msg = format!("[ISO/IEC 9075:1992 §17.1] {units} is past the range of a descriptor's field, a 64-bit integer");
        SqlError::new(Code::Data, msg).with_state(SqlState::NUMERIC_VALUE_OUT_OF_RANGE)
    })
}

/// `e`, or of one past an `i64` read as an item number or a number of
/// occurrences, the error of an index past every area's occurrences. Such
/// a value is no item, and more than an area may have [ISO/IEC 9075:1992
/// §17.2 GR3, §17.4 GR3, §17.5 GR2].
pub(super) fn past_index(e: SqlError) -> SqlError {
    if e.state == Some(SqlState::NUMERIC_VALUE_OUT_OF_RANGE) {
        let msg = format!("[ISO/IEC 9075:1992 §17.2 GR3, §17.4 GR3, §17.5 GR2] an item number or count past any area's: {}", e.msg);
        return dynamic_error(SqlState::INVALID_DESCRIPTOR_INDEX, msg);
    }
    e
}

impl Session {
    /// [ISO/IEC 9075:1992 §5.4 SR14-SR16] The value of extended name `n`,
    /// a character string of at most 128 octets, without leading or trailing
    /// spaces, which conforms to the Format and Syntax Rules of an
    /// `<identifier>`, else the exception `invalid` [§17.2 GR1, §17.6 GR8,
    /// §17.13 GR4].
    pub(super) fn extended(&self, n: &ExtendedName, params: &Params, invalid: (SqlState, &str)) -> Result<Name> {
        let (Value::Char(s), _) = value_of(self, &n.value, params)? else {
            let msg = "[ISO/IEC 9075:1992 §5.4 SR14-SR16] the value is a character string";
            return Err(SqlError::new(Code::SyntaxRule, msg).or_at(n.at));
        };
        if s.len() > MAX_NAME_OCTETS {
            let msg = format!("[ISO/IEC 9075:1992 §5.4 SR14-SR16] the name is longer than {MAX_NAME_OCTETS} octets");
            return Err(SqlError::new(Code::SyntaxRule, msg).or_at(n.at));
        }
        let name = s.trim_matches(' ');
        let conforms =
            lex(name).is_ok_and(|t| matches!(t.as_slice(), [Token { tok: Tok::Identifier(_), .. }, Token { tok: Tok::End, .. }]));
        if !conforms {
            let (state, rule) = invalid;
            return Err(dynamic_error(state, format!("[ISO/IEC 9075:1992 {rule}] '{name}' is not an <identifier>")).or_at(n.at));
        }
        Ok(Name { scope: Some(n.scope), name: name.to_owned() })
    }

    /// The name `n`, a `<statement name>` or `<cursor name>`, or an
    /// extended name as `extended` takes it.
    pub(super) fn dynamic_name(&self, n: &DynamicName, params: &Params, invalid: (SqlState, &str)) -> Result<Name> {
        match n {
            DynamicName::Named(name, _) => Ok(Name::plain(name)),
            DynamicName::Extended(e) => self.extended(e, params, invalid),
        }
    }

    /// [ISO/IEC 9075:1992 §17] Runs `d` in the transaction `cx` gives. Each
    /// of these statements is transaction initiating [§4.22.6]. Whether
    /// EXECUTE and EXECUTE IMMEDIATE are depends on the statement they run,
    /// and `execute_dynamic` runs them.
    pub(super) fn run_dynamic(&self, cx: StatementContext<'_>, d: &DynamicStatement, params: &mut Params) -> Result<Completion> {
        match d {
            DynamicStatement::AllocateDescriptor { name, max } => self.allocate_descriptor(name, max.as_ref(), params),
            DynamicStatement::DeallocateDescriptor(name) => self.deallocate_descriptor(name, params),
            DynamicStatement::GetDescriptor { name, info } => self.get_descriptor(name, info, params),
            DynamicStatement::SetDescriptor { name, info } => self.set_descriptor(name, info, params),
            DynamicStatement::Prepare { name, source } => self.prepare_named(cx.st, name, source, params),
            DynamicStatement::DeallocatePrepare(name) => self.deallocate_prepare(name, params),
            DynamicStatement::Describe { input, nesting, name, descriptor } => self.describe((*input, *nesting), name, descriptor, params),
            DynamicStatement::AllocateCursor { cursor, insensitive, scroll, statement } => {
                self.allocate_cursor(cursor, (*insensitive, *scroll), statement, params)
            }
            DynamicStatement::Open { cursor, using } => self.dynamic_open(cx, cursor, using.as_ref(), params),
            DynamicStatement::Fetch { cursor, orientation, using } => self.dynamic_fetch(cx, cursor, (orientation, using), params),
            DynamicStatement::Close(cursor) => self.dynamic_close(cursor, params),
            DynamicStatement::DeletePositioned { table, cursor, .. } => self.dynamic_delete(cx, table, cursor, params),
            DynamicStatement::UpdatePositioned { table, set, cursor, .. } => self.dynamic_update(cx, (table, set), cursor, params),
            // [ISO/IEC 9075-2:2023 §20.6 GR1] Run directly, there is no PTF
            // data area, so its target identifies none.
            DynamicStatement::CopyDescriptor { target, .. } => Err(no_ptf_area(target)),
            DynamicStatement::PipeRow(_) => {
                let msg =
                    "[ISO/IEC 9075-2:2023 §20.28 GR1] PIPE ROW is executed by a PTF start, fulfill or finish component procedure alone";
                Err(dynamic_error(SqlState::PIPE_ROW_OUTSIDE, msg.to_owned()))
            }
        }
    }
}

/// [ISO/IEC 9075-2:2023 §5.4 SR11] The `<PTF descriptor name>` or `<PTF
/// cursor name>` `name` identifies nothing where no PTF component
/// procedure runs, which alone has a PTF data area (33000, or 34000 of a
/// cursor's).
pub(super) fn no_ptf_area(name: &ExtendedName) -> SqlError {
    no_ptf_area_here().or_at(name.at)
}

/// `no_ptf_area`, of no place in the statement.
pub(crate) fn no_ptf_area_here() -> SqlError {
    let msg = "[ISO/IEC 9075-2:2023 §5.4] a PTF descriptor or cursor name identifies one of the PTF data area of the PTF component \
               procedure running, and none runs";
    dynamic_error(SqlState::INVALID_DESCRIPTOR_NAME, msg.to_owned())
}

/// [ISO/IEC 9075:1992 §18.1 GR1c, Table 22; ISO/IEC 9075-2:2023 §23.1
/// GR2d, Table 39] How COMMAND_FUNCTION and COMMAND_FUNCTION_CODE name `d`.
pub(super) fn command(d: &DynamicStatement) -> Command {
    match d {
        DynamicStatement::AllocateDescriptor { .. } => commands::ALLOCATE_DESCRIPTOR,
        DynamicStatement::DeallocateDescriptor(_) => commands::DEALLOCATE_DESCRIPTOR,
        DynamicStatement::GetDescriptor { .. } => commands::GET_DESCRIPTOR,
        DynamicStatement::SetDescriptor { .. } => commands::SET_DESCRIPTOR,
        DynamicStatement::Prepare { .. } => commands::PREPARE,
        DynamicStatement::DeallocatePrepare(_) => commands::DEALLOCATE_PREPARE,
        DynamicStatement::Describe { .. } => commands::DESCRIBE,
        DynamicStatement::AllocateCursor { .. } => commands::ALLOCATE_CURSOR,
        DynamicStatement::Open { .. } => commands::DYNAMIC_OPEN,
        DynamicStatement::Fetch { .. } => commands::DYNAMIC_FETCH,
        DynamicStatement::Close(_) => commands::DYNAMIC_CLOSE,
        DynamicStatement::DeletePositioned { .. } => commands::DYNAMIC_DELETE_CURSOR,
        DynamicStatement::UpdatePositioned { .. } => commands::DYNAMIC_UPDATE_CURSOR,
        DynamicStatement::CopyDescriptor { .. } => commands::COPY_DESCRIPTOR,
        DynamicStatement::PipeRow(_) => commands::PIPE_ROW,
    }
}

/// The table `d` changes a row of, and the rule that refuses it in a READ
/// ONLY transaction [§13.6 GR1, §13.9 GR1, §17.17 GR1, §17.18 GR1]. Only a
/// positioned DELETE or UPDATE through an extended cursor has one.
pub(super) fn changed_table(d: &DynamicStatement) -> Option<(&TableName, &'static str)> {
    match d {
        DynamicStatement::DeletePositioned { table, .. } => Some((table, "§13.6 GR1")),
        DynamicStatement::UpdatePositioned { table, .. } => Some((table, "§13.9 GR1")),
        DynamicStatement::AllocateDescriptor { .. }
        | DynamicStatement::DeallocateDescriptor(_)
        | DynamicStatement::GetDescriptor { .. }
        | DynamicStatement::SetDescriptor { .. }
        | DynamicStatement::Prepare { .. }
        | DynamicStatement::DeallocatePrepare(_)
        | DynamicStatement::Describe { .. }
        | DynamicStatement::AllocateCursor { .. }
        | DynamicStatement::Open { .. }
        | DynamicStatement::Fetch { .. }
        | DynamicStatement::Close(_)
        | DynamicStatement::CopyDescriptor { .. }
        | DynamicStatement::PipeRow(_) => None,
    }
}

/// [ISO/IEC 9075:1992 §18.1 GR1c, Table 22; ISO/IEC 9075-2:2023 §23.1
/// GR2d, Table 39] How COMMAND_FUNCTION and COMMAND_FUNCTION_CODE name `e`.
pub(super) fn execute_command(e: &ExecuteStatement) -> Command {
    match e {
        ExecuteStatement::Prepared { .. } => commands::EXECUTE,
        ExecuteStatement::Immediate(_) => commands::EXECUTE_IMMEDIATE,
    }
}
