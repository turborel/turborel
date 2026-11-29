//! \[DESIGN\] A procedure's body compiled (RULES.md D841).
//!
//! As a CALL first runs a procedure whose body its session keeps (RULES.md
//! D406), the body's program is compiled to a tree of code (`code.rs`).
//! The tree is kept with the program and made again whenever the program
//! is (D45, D414). It runs without the interpreter (`run.rs`, `flow.rs`).
//! Values, point reads and changes by a whole unique key run straight
//! (`valued.rs`, `evaluated.rs`, `change.rs`, `folded.rs`). Every other
//! statement runs through the session as its host, as the interpreter
//! runs it. So any body runs, with the interpreter's semantics.
//! EXECUTOR.COMPILED_PROCEDURES OFF runs each body by the interpreter.

mod append;
mod change;
mod code;
mod evaluated;
mod flow;
mod folded;
mod run;
mod valued;

pub(in crate::db) use change::{compiled_procedures, runs_straight};

use super::super::super::{Session, StatementContext};
use super::super::kept::KeptProgram;
use crate::error::Result;
use crate::exec::{Ended, Host, unhandled};
use crate::logical::{Program, Step};
use crate::params::Params;
use code::Node;
use run::{Exec, Flow, Stop};

/// A procedure's body compiled.
#[derive(Debug)]
pub(in crate::db) struct Compiled {
    body: Node,
    /// Whether nothing of it reads the diagnostics area as it runs
    /// (`run.rs`, `unread`, RULES.md D943).
    unread: bool,
}

impl Compiled {
    /// `program` compiled. None if it holds a CALL bound with it. Only a
    /// function's body, or the body of a procedure a function invokes,
    /// holds one (`binder/psm/inline.rs`).
    pub(in crate::db) fn of(program: &Program) -> Option<Compiled> {
        let mut work = vec![&program.body];
        while let Some(step) = work.pop() {
            if let Step::Call(_) = step {
                return None;
            }
            work.extend(step.steps());
        }
        let body = code::compiled(program);
        let unread = run::unread(std::slice::from_ref(&body));
        Some(Compiled { body, unread })
    }
}

/// [ISO/IEC 9075-4:2006 draft Clause 14] The compiled program of `kept`
/// run by `session` in `cx` over `frame`, as `run_program` runs a program.
///
/// # Errors
///
/// An exception no handler handles.
pub(in crate::db) fn run_compiled(
    (session, cx): (&Session, StatementContext<'_>),
    (kept, compiled): (&KeptProgram, &Compiled),
    frame: &mut Params,
) -> Result<Ended> {
    let mut exec = Exec::new(session, cx, kept, frame);
    exec.unread = compiled.unread;
    let execution = exec.host.execution();
    exec.frame.set_execution(execution);
    let ran = exec.list(std::slice::from_ref(&compiled.body));
    // A body that reads no diagnostics placed no statement's condition
    // (RULES.md D943). So the warnings its statements heard are emptied,
    // as the next statement placed would empty them.
    if compiled.unread {
        session.unheard();
    }
    match ran {
        Ok((Flow::Return(v), _)) => Ok(Ended::Returned(v)),
        Ok((Flow::Next | Flow::Leave(_) | Flow::Iterate(_), completion)) => Ok(Ended::Completed(completion)),
        Err(Stop::Raised(e) | Stop::Unhandled(e)) => Err(unhandled(e)),
    }
}
