//! \[EXTENSION\] A program run with a debugger attached to its host's
//! session (RULES.md D1005, D1007, D1477). As each statement but a compound
//! statement begins, its frame is shown as it is, and the statement pauses
//! if a step or a breakpoint stops there. A breakpoint's condition is
//! judged first, here, in the frame, through the host as the program's own
//! conditions are, and one not true pauses nothing.
//!
//! With no debugger in the process, the run makes one relaxed load of a
//! static and does not call `Run::debugged` (RULES.md D1015). With none
//! attached to its session, `Run::debugged` looks once at the host's flag
//! and returns. Either way no frame is made, and nothing else is done.

use std::sync::Arc;
use std::time::Duration;

use super::Host;
use super::leaves::truth;
use super::run::{Run, Stop};
use crate::catalog::Catalog;
use crate::db::State;
use crate::debugger::{CursorShown, Frame, Kind, Link, Named, Origin, Tracked, judged, line_of, may_debug};
use crate::error::Result;
use crate::logical::Step;
use crate::params::{Params, RoutineScope, ScopedVariable};
use crate::settings::DEBUGGER_PAUSE_TIMEOUT_MS;
use crate::value::Value;

impl<H: Host> Run<'_, '_, H> {
    /// The statement `step` looked at by the debugger attached, if one is.
    /// Its frame is shown, and it pauses there if it stops there.
    ///
    /// # Errors
    ///
    /// The cancellation of the statement while it is paused.
    #[cold]
    #[inline(never)]
    pub(super) fn debugged(&mut self, step: &Step) -> std::result::Result<(), Stop> {
        let Some((link, st)) = self.host.debugged() else { return Ok(()) };
        if matches!(step, Step::Block(_)) {
            return Ok(());
        }
        if self.tracked.is_none() {
            let visible = link.debugger().is_ok_and(|d| may_debug(&*st.catalog, &d, self.program.origin.as_ref()));
            self.tracked = Tracked::enter(link, self.program, visible).map(Box::new);
        }
        let Some(tracked) = &self.tracked else { return Ok(()) };
        let at = tracked.place(step);
        if !tracked.visible() {
            tracked.update(|f| f.at = Some(at));
            return Ok(());
        }
        let (parameters, variables, cursors) = self.shown();
        let written = self.program.origin.as_ref().and_then(|o| text_of(&*st.catalog, o)).map(|text| line_of(text, at));
        tracked.update(|f| *f = Frame { at: Some(at), line: written, parameters, variables, cursors, ..f.clone() });
        let Some((reason, condition)) = tracked.stops(at) else { return Ok(()) };
        let (index, shared) = tracked.link();
        let Some(hit) = judged(index, reason, condition.map(|c| self.holds(&st, shared, &c))) else { return Ok(()) };
        let host = &*self.host;
        shared.pause(hit, pause_most(&st), &|| host.interrupted()).map_err(Stop::Unhandled)
    }

    /// \[EXTENSION\] Whether the breakpoint's condition `condition` is true
    /// here, in the frame, bound in `st` as of the user the debugger of
    /// `link` runs as (RULES.md D1477). Its names are the frame's
    /// parameters, or a trigger's transition variables, and the variables
    /// in scope. No frame is pushed while it is judged.
    ///
    /// # Errors
    ///
    /// The condition's, as it is read, bound or evaluated.
    fn holds(&self, st: &State, link: &Link, condition: &str) -> Result<bool> {
        let variables = self.scopes.iter().flat_map(|s| &s.block.variables);
        let variables =
            variables.map(|v| ScopedVariable { label: None, name: v.name.clone(), data_type: v.data_type.clone(), slot: v.slot });
        let scope = RoutineScope { variables: variables.collect(), ..(*self.program.scope).clone() };
        let width = self.frame.dynamic_values().len();
        let mut params = Params::of_routine(vec![Value::Null; width], Arc::new(scope));
        if let Some(t) = self.frame.transitions_shared() {
            params = params.with_transitions(t);
        }
        let leaf = crate::debugger::leaf(st, &link.debugger()?, &params.keeping().as_of_now(), condition)?;
        link.judging(|| truth(&*self.host, &leaf, &*self.frame))
    }

    /// The frame's parameters, or a trigger's transition variables, its
    /// variables in scope and its cursors in scope, each with its value.
    fn shown(&self) -> (Vec<Named>, Vec<Named>, Vec<CursorShown>) {
        let values = self.frame.dynamic_values();
        let value = |slot: usize| values.get(slot).cloned().unwrap_or(Value::Null);
        let parameters = if let Some(named) = transition_named(self.frame) {
            named
        } else {
            let declared = self.program.scope.parameters.iter().enumerate();
            declared.map(|(k, (name, t, _))| Named { name: name.clone(), data_type: t.to_string(), value: value(k) }).collect()
        };
        let blocks = self.scopes.iter().map(|s| s.block);
        let variables = blocks
            .clone()
            .flat_map(|b| &b.variables)
            .map(|v| Named { name: v.name.clone(), data_type: v.data_type.to_string(), value: value(v.slot) })
            .collect();
        let cursors = blocks
            .flat_map(|b| &b.cursors)
            .filter_map(|n| self.program.cursors.get(*n))
            .map(|c| CursorShown { name: c.name.clone(), open: self.host.cursor_open(&self.key(c)), query: c.text.clone() })
            .collect();
        (parameters, variables, cursors)
    }
}

/// The text of the routine or trigger `origin` names, as its definition
/// holds it, which a frame's place is a character of.
pub(crate) fn text_of<'c>(catalog: &'c dyn Catalog, origin: &Origin) -> Option<&'c str> {
    match origin.kind {
        Kind::Trigger => catalog.trigger(&origin.name).map(|t| t.text.as_str()),
        Kind::Procedure | Kind::Function => catalog.routine(&origin.name).map(|r| r.text.as_str()),
    }
}

/// The columns of the old and new transition variables of `frame`, each
/// with its value, if it is a triggered action's.
pub(crate) fn transition_named(frame: &Params) -> Option<Vec<Named>> {
    let t = frame.transitions()?;
    let values = frame.dynamic_values();
    let rows = [(t.old_row.as_deref(), 0), (t.new_row.as_deref(), t.columns.len())];
    let named = rows
        .iter()
        .filter_map(|(name, first)| name.map(|n| (n, *first)))
        .flat_map(|(row, first)| t.columns.iter().enumerate().map(move |(k, c)| (format!("{row}.{}", c.name), c, first.saturating_add(k))))
        .map(|(name, c, slot)| Named { name, data_type: c.data_type.to_string(), value: values.get(slot).cloned().unwrap_or(Value::Null) });
    Some(named.collect())
}

/// How long a pause in `st` waits for its debugger, DEBUGGER.PAUSE_TIMEOUT_MS.
pub(crate) fn pause_most(st: &State) -> Duration {
    Duration::from_millis(u64::try_from(st.settings.integer(DEBUGGER_PAUSE_TIMEOUT_MS)).unwrap_or_default())
}
