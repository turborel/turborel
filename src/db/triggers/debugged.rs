//! \[EXTENSION\] A statement of a triggered action run alone, as a plain
//! action's statements are, looked at by the debugger attached to the
//! session (RULES.md D1014). As it begins, a frame of the trigger is pushed,
//! showing where it begins and the transition variables. It pauses there if
//! a step or a breakpoint stops there, a breakpoint's condition judged
//! first over the transition variables, in the statement's transaction
//! (RULES.md D1477). A control statement is a program, whose own frame
//! does that (`exec/program/debug.rs`).

use super::super::{Session, StatementContext};
use crate::catalog::TriggerDesc;
use crate::debugger::{Kind, Link, Origin, Tracked, judged, line_of, may_debug};
use crate::error::Result;
use crate::exec::{Runner, pause_most, rows, transition_named};
use crate::params::Params;
use crate::value::Value;

impl Session {
    /// The statement of `t`'s action beginning at `at`, run with `params`
    /// in `cx`, looked at by the debugger attached. It gives the
    /// statement's frame, kept while it runs, if a debugger is attached.
    ///
    /// # Errors
    ///
    /// The cancellation of the statement while it is paused.
    pub(super) fn trigger_step(&self, cx: StatementContext<'_>, t: &TriggerDesc, at: usize, params: &Params) -> Result<Option<Tracked>> {
        let st = cx.st;
        let Some(link) = self.stop.debugged().link() else { return Ok(None) };
        let origin = Origin { kind: Kind::Trigger, name: t.name.clone(), shown: t.name.clone() };
        let visible = link.debugger().is_ok_and(|d| may_debug(&*st.catalog, &d, Some(&origin)));
        let Some(tracked) = Tracked::alone(link, origin, visible) else { return Ok(None) };
        if !visible {
            tracked.update(|f| f.at = Some(at));
            return Ok(Some(tracked));
        }
        let parameters = transition_named(params).unwrap_or_default();
        tracked.update(|f| (f.at, f.line, f.parameters) = (Some(at), Some(line_of(&t.text, at)), parameters));
        if let Some((reason, condition)) = tracked.stops(at) {
            let (index, shared) = tracked.link();
            if let Some(hit) = judged(index, reason, condition.map(|c| holds(cx, shared, params, &c))) {
                shared.pause(hit, pause_most(st), &|| self.stop.check())?;
            }
        }
        Ok(Some(tracked))
    }
}

/// \[EXTENSION\] Whether the breakpoint's condition `condition` is true of
/// the transition variables `params`, evaluated in `cx`'s transaction as
/// the trigger's WHEN is, bound as of the user the debugger of `link` runs
/// as (RULES.md D1477). No frame is pushed while it is judged.
///
/// # Errors
///
/// The condition's, as it is read, bound or evaluated.
fn holds(cx: StatementContext<'_>, link: &Link, params: &Params, condition: &str) -> Result<bool> {
    let leaf = crate::debugger::leaf(cx.st, &link.debugger()?, &params.keeping().as_of_now(), condition)?;
    let found = link.judging(|| rows(&Runner::new(cx.st, cx.tx.id), &leaf, params, Some(1)))?;
    Ok(matches!(found.first().and_then(|row| row.first()), Some(Value::Bool(true))))
}
