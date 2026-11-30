//! \[EXTENSION\] A breakpoint's condition, judged where it is hit (RULES.md
//! D1477). The target judges it on its own thread, in the frame it stopped
//! in, before anything pauses. So a condition that is not true costs the
//! target one evaluation, the debugger hears nothing, and no pause is
//! seen, timed or resumed.
//!
//! The condition is bound as a value of the program is, a leaf over the
//! frame (`logical/program.rs`). Its names are of the parameters, the
//! transition variables and the SQL variables in scope where the statement
//! is, the innermost first. It is bound with the privileges of the user the
//! debugger runs as, as the debugger evaluated it before. A condition that
//! cannot be judged, because it names nothing in scope or its evaluation
//! raises an exception, pauses the target as if it were true, and the
//! pause shows the error. The debugger so learns its condition is wrong,
//! and the target's statement never fails for it.

use super::{Hit, Reason};
use crate::ast::SearchCondition;
use crate::binder::{Context, bind_watched};
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::logical::Leaf;
use crate::params::Params;
use crate::parser::Parser;

/// The `<search condition>` `text`, written alone, as a breakpoint's
/// condition is.
///
/// # Errors
///
/// The text is not a `<search condition>`, or is one after `<XML lexically
/// scoped options>`, which no frame has a scope for.
pub(crate) fn condition_of(text: &str) -> Result<SearchCondition> {
    let (options, condition) = Parser::with_extensions(text, true)?.check_condition()?;
    if options.is_some() {
        return Err(SqlError::new(Code::SyntaxRule, "[EXTENSION] a breakpoint's condition is a <search condition> alone"));
    }
    Ok(condition)
}

/// The condition `text` bound in `st` as a leaf over the frame whose scope
/// `params` gives, with the privileges of `debugger`.
///
/// # Errors
///
/// As `condition_of`, and the binding's.
pub(crate) fn leaf(st: &State, debugger: &str, params: &Params, text: &str) -> Result<Leaf> {
    let condition = condition_of(text)?;
    bind_watched(Context::new(st, debugger, params), &condition)
}

/// The hit of the frame `index`, stopped for `reason`, if it pauses. That
/// is so unless its breakpoint's condition was judged and is not true.
/// `judged` is none of a step or a breakpoint with no condition. A
/// condition that could not be judged pauses, its error shown.
pub(crate) fn judged(index: usize, reason: Reason, judged: Option<Result<bool>>) -> Option<Hit> {
    let failed = match judged {
        None | Some(Ok(true)) => None,
        Some(Ok(false)) => return None,
        Some(Err(e)) => Some(e.to_string()),
    };
    Some(Hit { index, reason, failed })
}
