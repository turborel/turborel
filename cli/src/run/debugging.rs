//! \[EXTENSION\] `\debug` run (RULES.md D1036). Each word is one call of
//! the client's debugger (`turborel_client::debug`) on the current
//! connection, and what it gave is written as lines. A pause is written as
//! its call stack, the innermost frame first, each with its routine, its
//! line and column, and its parameters, variables and cursors. A text is
//! written a line each, numbered as breakpoints number them. Stepping or going on
//! resumes the pause the session is in as the word is run (RULES.md
//! D1478).

use std::io::{Read, Write};
use std::time::Duration;

use turborel::catalog::QualifiedName;
use turborel_client::Failure;
use turborel_client::connection::Connection;
use turborel_client::debug::{DebugBreakpoint, Event, Frame, Kind, Named, Paused, Reason};

use super::{Next, Shell, Statements};
use crate::command::DebugCommand;
use crate::format::cell;

/// The part `typed` of a name, as SQL reads an `<identifier>` [ISO/IEC
/// 9075-2:2023 §5.2]. Within double quotes it is as written, each doubled
/// quote one. Else it is in upper case.
fn identifier(typed: &str) -> String {
    match typed.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(delimited) => delimited.replace("\"\"", "\""),
        None => typed.to_uppercase(),
    }
}

/// The name `typed`, as SQL reads a `<schema qualified name>`. Its schema
/// is before a period outside double quotes, if one is, and each part is
/// read as an identifier.
fn qualified(typed: &str) -> QualifiedName {
    match period(typed).map(|at| (typed.get(..at), typed.get(at.saturating_add(1)..))) {
        Some((Some(schema), Some(name))) => QualifiedName { auth: identifier(schema), ident: identifier(name) },
        Some(_) | None => QualifiedName { auth: String::new(), ident: identifier(typed) },
    }
}

/// Where in `typed` the first period outside double quotes is, if one is.
/// A doubled quote within quotes closes and opens them again, so it keeps
/// the period after it inside.
fn period(typed: &str) -> Option<usize> {
    let mut quoted = false;
    for (at, c) in typed.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == '.' && !quoted {
            return Some(at);
        }
    }
    None
}

/// What `asked` gives of `connection`, written as lines, null values as
/// `null`.
///
/// # Errors
///
/// The call's failure, as the server reports it.
pub(crate) fn debugged<S: Read + Write>(connection: &mut Connection<S>, asked: &DebugCommand, null: &str) -> Result<String, Failure> {
    Ok(match asked {
        DebugCommand::Id => format!("This is connection {}.", connection.debug_id()?),
        DebugCommand::Attach(id) => connection.debug_attach(*id).map(|()| format!("Attached to connection {id}."))?,
        DebugCommand::Detach => connection.debug_detach().map(|()| "Detached.".to_owned())?,
        DebugCommand::Break { kind, name, line, condition } => {
            let set = connection.debug_break((*kind, &qualified(name)), *line, condition.as_deref())?;
            format!("Breakpoint {}.", breakpoint(&set))
        }
        DebugCommand::Clear(number) => connection.debug_clear(*number).map(|()| format!("Breakpoint {number} cleared."))?,
        DebugCommand::Breakpoints => {
            let all = connection.debug_breakpoints()?;
            if all.is_empty() { "No breakpoints.".to_owned() } else { all.iter().map(breakpoint).collect::<Vec<_>>().join("\n") }
        }
        DebugCommand::Resume(how) => {
            // [EXTENSION] RULES.md D1478. The pause resumed is the one the
            // session is in now. Pauses count from 1, so a session paused in
            // none is refused as not paused (TBD01).
            let pause = connection.debug_stack()?.map_or(0, |p| p.number);
            connection.debug_resume(pause, *how).map(|()| "Going on.".to_owned())?
        }
        DebugCommand::Interrupt => connection.debug_interrupt().map(|()| "Pausing at the next statement.".to_owned())?,
        DebugCommand::Stack => connection.debug_stack()?.map_or_else(|| "Running.".to_owned(), |p| stack(&p, null)),
        DebugCommand::Text { kind, name } => {
            let (specific, text) = connection.debug_text((*kind, &qualified(name)))?;
            written(&specific, &text)
        }
        DebugCommand::Wait(within) => connection.debug_wait(*within)?.map_or_else(|| nothing_within(*within), |e| event(&e, null)),
    })
}

/// The text of the routine or trigger `specific`, a line each, its
/// number first, as breakpoints count lines (RULES.md D1475).
fn written(specific: &QualifiedName, text: &str) -> String {
    let lines = text.lines().enumerate().map(|(n, line)| format!("{:>3}  {line}", n.saturating_add(1)).trim_end().to_owned());
    std::iter::once(format!("{}.{}:", specific.auth, specific.ident)).chain(lines).collect::<Vec<_>>().join("\n")
}

/// That no event came within `within`.
fn nothing_within(within: Option<Duration>) -> String {
    within.map_or_else(|| "No event.".to_owned(), |w| format!("No event within {} seconds.", w.as_secs_f64()))
}

/// A breakpoint, its number, routine, line and condition.
fn breakpoint(b: &DebugBreakpoint) -> String {
    let line = format!("{} at {}.{} line {}", b.number, b.routine.auth, b.routine.ident, b.line);
    match &b.condition {
        Some(condition) => format!("{line} where {condition}"),
        None => line,
    }
}

/// An event, as lines.
fn event(e: &Event, null: &str) -> String {
    match e {
        Event::Paused(p) => stack(p, null),
        Event::TimedOut => "Timed out: the session went on by itself.".to_owned(),
        Event::Cancelled => "Canceled: the session's statement was canceled, and it went on.".to_owned(),
        Event::Ended => "The session ended: detached.".to_owned(),
    }
}

/// A pause, as lines. They say why, then each frame, the innermost first.
fn stack(p: &Paused, null: &str) -> String {
    let mut lines = vec![match p.reason {
        Reason::Breakpoint(number) => format!("Paused at breakpoint {number}."),
        Reason::Step => "Paused.".to_owned(),
    }];
    // [EXTENSION] RULES.md D1477. A condition that could not be judged
    // paused, and says why.
    lines.extend(p.failed.iter().map(|e| format!("Its condition could not be judged: {e}")));
    for (depth, f) in p.frames.iter().rev().enumerate() {
        lines.push(format!("#{} {}", depth.saturating_add(1), frame_head(f)));
        lines.extend(f.parameters.iter().chain(&f.variables).map(|n| format!("    {}", named(n, null))));
        lines.extend(f.cursors.iter().map(|c| format!("    CURSOR {} {}: {}", c.name, if c.open { "open" } else { "closed" }, c.query)));
    }
    lines.join("\n")
}

/// A frame's routine and place.
fn frame_head(f: &Frame) -> String {
    let Some(origin) = &f.origin else { return "a statement run directly".to_owned() };
    let kind = match origin.kind {
        Kind::Procedure => "PROCEDURE",
        Kind::Function => "FUNCTION",
        Kind::Trigger => "TRIGGER",
    };
    let place = f.line.map_or_else(String::new, |(line, column)| format!(" line {line}, column {column}"));
    let mut head = format!("{kind} {}.{}{place}", origin.shown.auth, origin.shown.ident);
    if !f.visible {
        head.push_str(" (not debugged)");
    }
    head
}

/// A parameter or a variable, its type and its value.
fn named(n: &Named, null: &str) -> String {
    format!("{} {} = {}", n.name, n.data_type, cell(&n.value, null))
}

impl<S: Statements + ?Sized, C: FnMut() -> Duration> Shell<'_, S, C> {
    /// `\debug` does what `asked` says, of the current connection.
    pub(super) fn debug(&mut self, asked: &DebugCommand) -> Next {
        let null = self.layout.null.clone();
        match self.connection.debug(asked, &null) {
            Ok(text) => self.say(&text),
            Err(failure) => self.tell(&format!("\\debug: {failure}"), Next::Go),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1036 [ISO/IEC 9075-2:2023 §5.2]. A
    /// routine's name is split at its first period outside double quotes,
    /// each part read as an identifier. Regression test (R-TEST-7). A
    /// period within a delimited schema name split it there.
    #[test]
    fn a_name_is_split_at_a_period_outside_quotes() {
        let name = |auth: &str, ident: &str| QualifiedName { auth: auth.to_owned(), ident: ident.to_owned() };
        assert_eq!(qualified("s.r"), name("S", "R"));
        assert_eq!(qualified("r"), name("", "R"));
        assert_eq!(qualified("\"a.b\".r"), name("a.b", "R"));
        assert_eq!(qualified("\"a\"\".b\".\"r.s\""), name("a\".b", "r.s"));
    }
}
