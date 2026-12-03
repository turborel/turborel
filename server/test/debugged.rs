//! The routine debugger's events, detach, conditions, pauses and texts over
//! the native protocol (RULES.md D1475 to D1479). An event told while the
//! debugger's client is idle is sent at once. Detach lets the target go
//! before it is answered, so another may attach at once. A conditional
//! breakpoint pauses only where its condition is true, each pause is
//! numbered, and a resume names its pause. A debugger reads the text its
//! lines count in.

use std::time::Duration;

use turborel::catalog::QualifiedName;
use turborel_client::debug::{Action, Event, Kind, Reason};

use crate::common::debugged::{COMES, defined, paused, running, value};
use crate::common::{start, state};

/// The procedure P of ANN's schema.
fn p() -> QualifiedName {
    QualifiedName { auth: "ANN".into(), ident: "P".into() }
}

/// Verifies: [EXTENSION] RULES.md D1476, D1032. An event told while the
/// debugger's client is idle after a request is sent at once, before the
/// client's next request is read. The target's end is told before its
/// connection is closed, so once `terminate` returns Ended has been told.
/// The debugger's next request then finds it detached (TBD01), Ended kept
/// before its reply. It is a regression test. When a worker waited on the
/// debugger's client for its next request, up to `HOME_WAITED`, it read
/// that request first, which found the debugger attached, and this test
/// failed.
#[test]
fn an_event_reaches_an_idle_debugger_at_once() {
    let db = defined();
    let server = start(&db, &[]);
    let (mut debugger, mut target) = (server.connect("ANN"), server.connect("ANN"));
    debugger.debug_attach(target.debug_id().unwrap()).unwrap();
    assert!(debugger.debug_breakpoints().unwrap().is_empty(), "a request, after which the client is idle");
    target.terminate().unwrap();
    let refused = debugger.debug_breakpoints().unwrap_err();
    assert_eq!(state(&refused).0, "TBD01", "Ended was sent first, so the debugger is detached");
    assert!(matches!(debugger.debug_wait(Some(COMES)).unwrap(), Some(Event::Ended)), "kept as its reply was read");
}

/// Verifies: [EXTENSION] RULES.md D1479, D1010, D1013. A debugger detached
/// lets its paused target go before Detach is answered, so another
/// connection attaches at once and the target's CALL completes. It is a
/// regression test. When the detached debugger went only once its wait
/// under way ended, the Attach right after was refused (TBD01) and this
/// test failed.
#[test]
fn a_detach_lets_the_target_go_at_once() {
    let db = defined();
    let server = start(&db, &[]);
    let (mut first, mut second, mut target) = (server.connect("ANN"), server.connect("ANN"), server.connect("ANN"));
    let id = target.debug_id().unwrap();
    first.debug_attach(id).unwrap();
    first.debug_break((Kind::Procedure, &p()), 4, None).unwrap();
    let call = running(target, "CALL P (3)");
    assert_eq!(paused(&mut first).reason, Reason::Breakpoint(1), "heard of the wait, which goes on");
    first.debug_detach().unwrap();
    second.debug_attach(id).unwrap();
    let code;
    (target, code) = call.join().unwrap();
    assert_eq!(code, 0, "let go as the first detached");
    assert!(second.debug_stack().unwrap().is_none(), "runs");
    second.debug_detach().unwrap();
    drop(target);
}

/// Verifies: [EXTENSION] RULES.md D1477, D1478. Over the wire, a
/// conditional breakpoint pauses only where its condition is true. The
/// pause is told with its number, the stack shows it, a resume naming
/// another pause is refused (TBD01), and the one naming it is taken. The
/// hit where it is false told nothing.
#[test]
fn a_conditional_breakpoint_pauses_only_where_true() {
    let db = defined();
    let server = start(&db, &[]);
    let (mut debugger, mut target) = (server.connect("ANN"), server.connect("ANN"));
    debugger.debug_attach(target.debug_id().unwrap()).unwrap();
    debugger.debug_break((Kind::Procedure, &p()), 4, Some("X > 3")).unwrap();
    let call = running(target, "BEGIN CALL P (1); CALL P (4); END");
    let at = paused(&mut debugger);
    assert_eq!((at.number, at.failed.as_deref(), value(&at, "X")), (1, None, "4".to_owned()));
    assert_eq!(debugger.debug_stack().unwrap().map(|p| p.number), Some(1));
    assert_eq!(state(&debugger.debug_resume(2, Action::Continue).unwrap_err()).0, "TBD01", "no pause 2");
    debugger.debug_resume(at.number, Action::Continue).unwrap();
    let code;
    (target, code) = call.join().unwrap();
    assert_eq!(code, 0);
    assert!(debugger.debug_wait(Some(Duration::from_millis(1))).unwrap().is_none(), "X = 1 passed by");
    debugger.debug_detach().unwrap();
    drop(target);
}

/// Verifies: [EXTENSION] RULES.md D1475, D1030. A debugger reads the text
/// of a routine it may debug, which its lines count in, with the
/// routine's specific name. A name of no schema is of the debugger's
/// default schema. A routine of none is refused (SQLCODE -103),
/// and a connection attached to none is refused (TBD01).
#[test]
fn a_debugger_reads_a_routines_text() {
    let db = defined();
    let server = start(&db, &[]);
    let (mut debugger, mut target) = (server.connect("ANN"), server.connect("ANN"));
    let p = QualifiedName { auth: String::new(), ident: "P".into() };
    assert_eq!(state(&debugger.debug_text((Kind::Procedure, &p)).unwrap_err()).0, "TBD01", "attached to none");
    debugger.debug_attach(target.debug_id().unwrap()).unwrap();
    let (specific, text) = debugger.debug_text((Kind::Procedure, &p)).unwrap();
    assert_eq!((specific.auth.as_str(), text.lines().nth(3)), ("ANN", Some("  SET Y = X * 2;")));
    let none = QualifiedName { auth: String::new(), ident: "NONE".into() };
    assert_eq!(debugger.debug_text((Kind::Procedure, &none)).unwrap_err().sqlcode, -103);
    debugger.debug_detach().unwrap();
    assert!(target.debug_id().is_ok());
}

/// Verifies: [EXTENSION] RULES.md D2765, D1010, D1013. A debugger whose
/// target's session ended detaches all the same, once, and attaches to
/// another session after. Waiting for Ended orders it, as the server tells
/// Ended only once it has detached the connection, so its Detach comes
/// after. It is a regression test. When that Detach was refused (TBD01),
/// the debugging chapter's `\debug detach` failed where its target's
/// connection closed before it came, and this test failed.
#[test]
fn a_detach_after_the_targets_end_succeeds() {
    let db = defined();
    let server = start(&db, &[]);
    let (mut debugger, mut target) = (server.connect("ANN"), server.connect("ANN"));
    debugger.debug_attach(target.debug_id().unwrap()).unwrap();
    target.terminate().unwrap();
    assert!(matches!(debugger.debug_wait(Some(COMES)).unwrap(), Some(Event::Ended)), "detached by the end");
    debugger.debug_detach().unwrap();
    assert_eq!(state(&debugger.debug_detach().unwrap_err()).0, "TBD01", "detached once");
    let mut other = server.connect("ANN");
    debugger.debug_attach(other.debug_id().unwrap()).unwrap();
    debugger.debug_detach().unwrap();
    assert!(other.debug_id().is_ok());
}
