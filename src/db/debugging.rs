//! \[EXTENSION\] A session's side of the routine debugger (RULES.md D1005
//! to D1012, `debugger.rs`). A session attaches to another by its
//! `DebugTarget`. It sets and clears breakpoints in the routines and
//! triggers it may debug, tells the paused target how to go on, and waits
//! for what it hears of it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Session;
use crate::catalog::{Catalog, QualifiedName, owner_of, sole};
use crate::debugger::{Action, Breakpoint, Event, Frame, Kind, Link, Paused, Reason, refused};
use crate::error::{Code, Result, SqlError};
use crate::txn::Stop;

/// A session a debugger may attach to. Another thread holds it of the
/// session, as it holds its `Stop` to cancel its statements
/// (`Session::canceller`).
#[derive(Debug, Clone)]
pub struct DebugTarget(Arc<Stop>);

impl DebugTarget {
    /// The session whose `Stop` is `stop`, as a server holds it of each
    /// connection.
    pub fn of(stop: Arc<Stop>) -> DebugTarget {
        DebugTarget(stop)
    }

    /// Cancels the statement the session runs, as `Stop::cancel` does,
    /// paused or not.
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

/// A debugger attached to a target session. It is detached as it is
/// dropped, and the target, if paused, goes on.
#[derive(Debug)]
pub struct Debugger {
    link: Arc<Link>,
    target: Arc<Stop>,
}

impl Session {
    /// \[EXTENSION\] What a debugger attaches to this session by.
    pub fn debug_target(&self) -> DebugTarget {
        DebugTarget(Arc::clone(&self.stop))
    }

    /// \[EXTENSION\] A debugger of the session `target`, run as this
    /// session's current user. The frames it sees into, and where it may
    /// set breakpoints, follow that user's privileges (RULES.md D1008).
    ///
    /// # Errors
    ///
    /// SQLSTATE TBD01 if `target` is this session, or has a debugger
    /// attached already.
    pub fn attach(&self, target: &DebugTarget) -> Result<Debugger> {
        if Arc::ptr_eq(&target.0, &self.stop) {
            return Err(refused("a session does not debug itself"));
        }
        let link = Arc::new(Link::new(&self.auth()));
        if !target.0.debugged().attach(Arc::clone(&link)) {
            return Err(refused("the session has a debugger attached already"));
        }
        Ok(Debugger { link, target: Arc::clone(&target.0) })
    }

    /// The specific name and text of the routine of `kind`, or of the
    /// trigger, `name`, if `user` may debug it. Its schema is this
    /// session's default if not given.
    fn debugged_text(&self, kind: Kind, name: &QualifiedName, user: &str) -> Result<(QualifiedName, String)> {
        let st = self.current_state()?;
        let catalog: &dyn Catalog = &*st.catalog;
        let auth = if name.auth.is_empty() { self.default_schema() } else { name.auth.clone() };
        let name = QualifiedName { auth, ident: name.ident.clone() };
        let who = sole(catalog, user);
        let no_debug = || SqlError::new(Code::Privilege, format!("[EXTENSION] {user} holds no DEBUG on {name}"));
        if kind == Kind::Trigger {
            let t = catalog.trigger(&name).ok_or_else(|| no_such(kind, &name))?;
            return if who.includes(owner_of(catalog, &name.auth)) { Ok((name, t.text.clone())) } else { Err(no_debug()) };
        }
        let routine = catalog.routine(&name).or_else(|| {
            let named = catalog.routines_named(&name);
            let of_kind: Vec<_> = named.into_iter().filter(|r| r.function() == (kind == Kind::Function)).collect();
            if let [one] = of_kind.as_slice() { Some(*one) } else { None }
        });
        let r = routine.filter(|r| r.function() == (kind == Kind::Function)).ok_or_else(|| no_such(kind, &name))?;
        if !r.debug_of(who, owner_of(catalog, &r.name.auth)).0 {
            return Err(no_debug());
        }
        Ok((r.specific.clone(), r.text.clone()))
    }
}

/// The refusal of a breakpoint in no routine or trigger (SQLCODE -103).
fn no_such(kind: Kind, name: &QualifiedName) -> SqlError {
    let what = match kind {
        Kind::Procedure => "procedure",
        Kind::Function => "function",
        Kind::Trigger => "trigger",
    };
    SqlError::new(Code::SyntaxRule, format!("[EXTENSION] there is no single {what} {name} to set a breakpoint in"))
}

/// The characters of line `line` of `text`, counted from 1. They run from
/// where it begins to where the next begins. It is `None` past the last
/// line.
pub(crate) fn line_span(text: &str, line: u32) -> Option<(usize, usize)> {
    let mut begins = std::iter::once(0).chain(text.chars().enumerate().filter(|&(_, c)| c == '\n').map(|(k, _)| k.saturating_add(1)));
    let first = begins.nth(usize::try_from(line.checked_sub(1)?).ok()?)?;
    Some((first, begins.next().unwrap_or(usize::MAX)))
}

impl Debugger {
    /// \[EXTENSION\] Sets a breakpoint at line `line`, from 1, of the text
    /// of the routine of `kind`, or of the trigger, `name`. A routine is
    /// named by its specific name, or by its name if it is the one routine
    /// of its kind of that name. The target pauses at each statement that
    /// begins on that line where `condition` is true, if given. That is a
    /// `<search condition>` over the frame's parameters and variables
    /// (RULES.md D1009). The name's schema, if empty, is `session`'s
    /// default. The user the debugger was attached as must be one that may
    /// debug the routine (RULES.md D1008).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no single routine of that name, or no
    /// such line. SQLCODE -104 if the user holds no DEBUG on it.
    pub fn break_at(
        &self,
        session: &Session,
        (kind, name): (Kind, &QualifiedName),
        line: u32,
        condition: Option<&str>,
    ) -> Result<Breakpoint> {
        let (specific, text) = session.debugged_text(kind, name, &self.link.debugger()?)?;
        let span =
            line_span(&text, line).ok_or_else(|| SqlError::new(Code::SyntaxRule, format!("[EXTENSION] {specific} has no line {line}")))?;
        let number = self.link.break_at(specific.clone(), (line, span), condition.map(str::to_owned))?;
        Ok(Breakpoint { number, routine: specific, line, span, condition: condition.map(str::to_owned) })
    }

    /// \[EXTENSION\] Clears the breakpoint `number`.
    ///
    /// # Errors
    ///
    /// SQLSTATE TBD01 if there is none of that number.
    pub fn clear(&self, number: u32) -> Result<()> {
        self.link.clear(number)
    }

    /// \[EXTENSION\] Its breakpoints, in the order they were set.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn breakpoints(&self) -> Result<Vec<Breakpoint>> {
        self.link.breakpoints()
    }

    /// \[EXTENSION\] Tells the paused target to go on as `action` says. It
    /// pauses at its next statement, into a routine it invokes or not, or
    /// at the next of the frame it returns to, or it runs to a breakpoint.
    ///
    /// # Errors
    ///
    /// SQLSTATE TBD01 if the target is not paused.
    pub fn resume(&self, action: Action) -> Result<()> {
        self.link.resume(action)
    }

    /// \[EXTENSION\] Tells the running target to pause at the next
    /// statement it runs of a routine the debugger may debug.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn interrupt(&self) -> Result<()> {
        self.link.interrupt()
    }

    /// \[EXTENSION\] The target's pause, with its call stack, if it is
    /// paused.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn paused(&self) -> Result<Option<Paused>> {
        self.link.paused()
    }

    /// \[EXTENSION\] The next event the debugger has not read of its
    /// target, waited for at most `most`. It is `None` if none came. A
    /// pause at a breakpoint whose condition is not true of the paused
    /// frame is no event. The condition is evaluated in `session` (RULES.md
    /// D1009). The target is then told to go on, and the wait goes on.
    ///
    /// # Errors
    ///
    /// A condition's evaluation's. SQLCODE -910 if a lock is poisoned.
    pub fn wait(&self, session: &Session, most: Duration) -> Result<Option<Event>> {
        let began = Instant::now();
        loop {
            let Some(event) = self.link.next_event(most.saturating_sub(began.elapsed()))? else { return Ok(None) };
            let Event::Paused(Paused { reason: Reason::Breakpoint(number), frames }) = &event else { return Ok(Some(event)) };
            let breakpoints = self.link.breakpoints()?;
            let condition = breakpoints.iter().find(|b| b.number == *number).and_then(|b| b.condition.as_deref());
            let (Some(condition), Some(frame)) = (condition, frames.last()) else { return Ok(Some(event)) };
            if holds(session, frame, condition)? {
                return Ok(Some(event));
            }
            self.link.resume(Action::Continue)?;
        }
    }

    /// \[EXTENSION\] Whether the target session has ended.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn ended(&self) -> Result<bool> {
        self.link.ended()
    }

    /// \[EXTENSION\] Detaches the debugger. Its breakpoints go, and the
    /// target, if paused, goes on as if never debugged.
    pub fn detach(self) {
        drop(self);
    }
}

/// \[EXTENSION\] Whether `condition` is true of the parameters and
/// variables of `frame`. It is evaluated in `session` as the search
/// condition of a query of one row, the frame's values, its columns named
/// as they are (RULES.md D1009).
fn holds(session: &Session, frame: &Frame, condition: &str) -> Result<bool> {
    let named: Vec<_> = frame.parameters.iter().chain(&frame.variables).collect();
    let (casts, columns): (Vec<_>, Vec<_>) = if named.is_empty() {
        (vec!["0".to_owned()], vec!["\"(NONE)\"".to_owned()])
    } else {
        named.iter().map(|n| (format!("CAST(? AS {})", n.data_type), format!("\"{}\"", n.name.replace('"', "\"\"")))).unzip()
    };
    let query = format!("SELECT 1 FROM (VALUES ({})) AS FRAME ({}) WHERE {condition}", casts.join(", "), columns.join(", "));
    let prepared = session.prepare(&query)?;
    let values: Vec<_> = named.iter().map(|n| n.value.clone()).collect();
    let mut rows = session.open_prepared(&prepared, &values)?;
    Ok(rows.fetch()?.is_some())
}

impl Drop for Debugger {
    fn drop(&mut self) {
        self.target.debugged().detach(&self.link);
    }
}
