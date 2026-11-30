//! \[EXTENSION\] A session's side of the routine debugger (RULES.md D1005
//! to D1012, D1475 to D1479, `debugger.rs`). A session attaches to another
//! by its `DebugTarget`. It sets and clears breakpoints in the routines and
//! triggers it may debug, reads their text, tells the paused target how to
//! go on from the pause it names, and waits for what it hears of it,
//! blocking or as a future.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use super::Session;
use crate::catalog::{Catalog, QualifiedName, owner_of, sole};
use crate::debugger::{Action, Breakpoint, Event, Kind, Link, Paused, condition_of, refused};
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

/// \[EXTENSION\] The next event of a debugger's target not yet read, as a
/// future (`Debugger::event`). It is woken as the event is told, so a task
/// waits for it as for any other, and no thread blocks (RULES.md D1476).
#[derive(Debug)]
pub struct NextEvent<'a> {
    link: &'a Link,
}

impl Future for NextEvent<'_> {
    type Output = Result<Option<Event>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.link.poll_event(cx)
    }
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
    /// session's default if not given. The rule is `may_debug`'s, which
    /// ROUTINE_TEXT and TRIGGER_TEXT show the text by (RULES.md D1008,
    /// D1475).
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

/// The refusal of a breakpoint in, or the text of, no routine or trigger
/// (SQLCODE -103).
fn no_such(kind: Kind, name: &QualifiedName) -> SqlError {
    let what = match kind {
        Kind::Procedure => "procedure",
        Kind::Function => "function",
        Kind::Trigger => "trigger",
    };
    SqlError::new(Code::SyntaxRule, format!("[EXTENSION] there is no single {what} {name} to debug"))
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
    /// debug the routine (RULES.md D1008). The condition is read now, and
    /// judged as each statement on the line begins (RULES.md D1477).
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no single routine of that name, or no
    /// such line. SQLCODE -104 if the user holds no DEBUG on it. The
    /// parser's if the condition is no `<search condition>`.
    pub fn break_at(
        &self,
        session: &Session,
        (kind, name): (Kind, &QualifiedName),
        line: u32,
        condition: Option<&str>,
    ) -> Result<Breakpoint> {
        if let Some(c) = condition {
            condition_of(c)?;
        }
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

    /// \[EXTENSION\] The specific name and text of the routine of `kind`,
    /// or of the trigger, `name`, as its definition holds it, which a
    /// breakpoint's line and a frame's place count in (RULES.md D1475). A
    /// routine is named as `break_at` names it.
    ///
    /// # Errors
    ///
    /// As `break_at`'s for its routine.
    pub fn text(&self, session: &Session, (kind, name): (Kind, &QualifiedName)) -> Result<(QualifiedName, String)> {
        session.debugged_text(kind, name, &self.link.debugger()?)
    }

    /// \[EXTENSION\] Tells the target, paused in the pause numbered `pause`,
    /// to go on as `action` says. It pauses at its next statement, into a
    /// routine it invokes or not, or at the next of the frame it returns
    /// to, or it runs to a breakpoint. A word to a pause that has ended is
    /// refused, so it never lets a later one go (RULES.md D1478).
    ///
    /// # Errors
    ///
    /// SQLSTATE TBD01 if the target is not paused in that pause.
    pub fn resume(&self, pause: u64, action: Action) -> Result<()> {
        self.link.resume(pause, action)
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
    /// target, waited for at most `most`, blocking. It is `None` if none
    /// came, or the target has ended or the debugger detached. A
    /// breakpoint whose condition is not true pauses nothing, so is no
    /// event (RULES.md D1477).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn wait(&self, most: Duration) -> Result<Option<Event>> {
        self.link.next_event(most)
    }

    /// \[EXTENSION\] The next event the debugger has not read of its
    /// target, as a future woken as it is told. It gives `None` once the
    /// target has ended or the debugger detached (RULES.md D1476).
    pub fn event(&self) -> NextEvent<'_> {
        NextEvent { link: &self.link }
    }

    /// \[EXTENSION\] Whether the target session has ended.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub fn ended(&self) -> Result<bool> {
        self.link.ended()
    }

    /// \[EXTENSION\] Detaches the debugger, at once, though another holds
    /// it still. Its breakpoints go, the target, if paused, goes on as if
    /// never debugged, and the target's next debugger may attach. A wait
    /// for its next event ends. Dropping it detaches it too (RULES.md
    /// D1479).
    pub fn detach(&self) {
        self.target.debugged().detach(&self.link);
    }
}

impl Drop for Debugger {
    fn drop(&mut self) {
        self.detach();
    }
}
