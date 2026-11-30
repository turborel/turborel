//! \[EXTENSION\] A breakpoint's condition, judged where it is hit, and a
//! resume tied to the pause it answers (RULES.md D1477, D1478). A
//! condition is judged on the target's own thread, in its frame, so one
//! that is not true pauses nothing and no one need wait for it. One that
//! cannot be judged pauses with its error. Each pause is numbered, and a
//! word to one that has ended is refused.

use std::time::Duration;

use turborel::debugger::{Action, Event, Kind, Reason};
use turborel::error::SqlState;

use crate::common::debugged::{defined, int, keys, named, paused, resumed, target, top, value};

/// Verifies: [EXTENSION] RULES.md D1477, D1011. A breakpoint whose
/// condition is false pauses nothing. The target runs to its end with no
/// debugger waiting on it, though DEBUGGER.PAUSE_TIMEOUT_MS is 0, and no
/// pause is shown, told or timed out, the target's end alone told. It is a
/// regression test. When the debugger's wait judged the condition, the
/// target paused at each hit and timed out, the debugger then heard pauses
/// it had to judge, and this test failed.
#[test]
fn a_false_condition_pauses_nothing() {
    let db = defined();
    db.set_setting("DEBUGGER.PAUSE_TIMEOUT_MS", &int(0)).unwrap();
    let a = db.session("A");
    let (t, go, thread) = target(&db, "A", "BEGIN CALL Q (1); CALL Q (2); END");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("Q")), 3, Some("Z > 5")).unwrap();
    go.send(()).unwrap();
    assert_eq!(thread.join().unwrap(), None);
    assert!(debugger.paused().unwrap().is_none(), "no pause shown");
    assert!(matches!(debugger.wait(Duration::ZERO).unwrap(), Some(Event::Ended)), "no pause told, none timed out");
    assert_eq!(keys(&a), ["2", "3", "3", "4"]);
}

/// Verifies: [EXTENSION] RULES.md D1477, D1011. DEBUGGER.PAUSE_TIMEOUT_MS
/// counts only a pause whose condition is true. Of two hits, the one where
/// it is false is passed by, and the one where it is true pauses, is told
/// as pause 1, and times out from there. The target's end alone is told
/// after.
#[test]
fn only_a_true_condition_pauses_and_times_out() {
    let db = defined();
    db.set_setting("DEBUGGER.PAUSE_TIMEOUT_MS", &int(0)).unwrap();
    let a = db.session("A");
    let (t, go, thread) = target(&db, "A", "BEGIN CALL Q (1); CALL Q (7); END");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("Q")), 3, Some("Z > 5")).unwrap();
    go.send(()).unwrap();
    assert_eq!(thread.join().unwrap(), None);
    let p = paused(&debugger);
    assert_eq!((p.number, p.reason, p.failed.as_deref(), value(top(&p), "Z")), (1, Reason::Breakpoint(1), None, "7".to_owned()));
    assert!(matches!(debugger.wait(Duration::ZERO).unwrap(), Some(Event::TimedOut)));
    assert!(matches!(debugger.wait(Duration::ZERO).unwrap(), Some(Event::Ended)), "the false hit told nothing");
}

/// Verifies: [EXTENSION] RULES.md D1478, D1013. Each pause is numbered,
/// from 1, and a resume names the pause it answers. A word to a pause that
/// has ended is refused (TBD01) and leaves the next pause paused, and a
/// second word to one pause is refused too. It is a regression test. When
/// a resume named no pause, a late one meant for the first let the second
/// go, and this test failed.
#[test]
fn a_resume_answers_only_its_own_pause() {
    let db = defined();
    let a = db.session("A");
    let (t, go, thread) = target(&db, "A", "BEGIN CALL Q (1); CALL Q (7); END");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("Q")), 3, None).unwrap();
    go.send(()).unwrap();
    let first = paused(&debugger);
    assert_eq!((first.number, value(top(&first), "Z")), (1, "1".to_owned()));
    debugger.resume(first.number, Action::Continue).unwrap();
    let second = paused(&debugger);
    assert_eq!((second.number, value(top(&second), "Z")), (2, "7".to_owned()));
    let late = debugger.resume(first.number, Action::Continue).unwrap_err();
    assert_eq!(late.sqlstate(), SqlState::DEBUGGER, "a word to the first pause");
    assert_eq!(debugger.paused().unwrap().map(|p| p.number), Some(second.number), "the second stays paused");
    debugger.resume(second.number, Action::Continue).unwrap();
    assert_eq!(thread.join().unwrap(), None);
    assert_eq!(debugger.resume(second.number, Action::Continue).unwrap_err().sqlstate(), SqlState::DEBUGGER, "ended");
}

/// Verifies: [EXTENSION] RULES.md D1477. A condition that cannot be judged,
/// as it names nothing in scope or its evaluation raises an exception,
/// pauses the target as if it were true, and the pause shows the error with
/// its SQLSTATE. Resumed, the target's statement goes on and succeeds.
#[test]
fn a_condition_that_cannot_be_judged_pauses_with_its_error() {
    for (condition, sqlstate) in [("NOPE > 1", "42"), ("Z / (Z - 1) > 1", "22012")] {
        let db = defined();
        let a = db.session("A");
        let (t, go, thread) = target(&db, "A", "CALL Q (1)");
        let debugger = a.attach(&t).unwrap();
        debugger.break_at(&a, (Kind::Procedure, &named("Q")), 3, Some(condition)).unwrap();
        go.send(()).unwrap();
        let p = paused(&debugger);
        let failed = p.failed.clone().unwrap_or_default();
        assert!(failed.contains(&format!("SQLSTATE {sqlstate}")), "{condition}: {failed}");
        assert_eq!(p.reason, Reason::Breakpoint(1), "{condition}");
        resumed(&debugger, Action::Continue);
        assert_eq!(thread.join().unwrap(), None, "{condition}");
    }
}

/// Verifies: [EXTENSION] RULES.md D1477, D1009. A condition reads the
/// frame where it is hit by the names the statement sees. Of a procedure
/// they are its parameters and the variables in scope, of a function a
/// query evaluates its parameters and variables too, and of a triggered
/// action of statements alone its transition variables. Each pauses where
/// its condition is true, and a condition on a variable not yet in scope
/// cannot be judged.
#[test]
fn a_condition_reads_the_frame_where_it_is_hit() {
    let db = defined();
    let a = db.session("A");
    a.run("CREATE TABLE S (K INTEGER)").unwrap();
    a.run("CREATE TRIGGER TP AFTER INSERT ON S REFERENCING NEW ROW AS N FOR EACH ROW\nBEGIN ATOMIC\n  INSERT INTO T VALUES (N.K);\nEND")
        .unwrap();
    a.commit().unwrap();
    let (t, go, thread) = target(&db, "A", "BEGIN CALL P (3); INSERT INTO S VALUES (1), (2); END");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("P")), 6, Some("Y = 2 * X AND X = 3")).unwrap();
    debugger.break_at(&a, (Kind::Function, &named("F")), 5, Some("W = V + 100")).unwrap();
    debugger.break_at(&a, (Kind::Trigger, &named("TP")), 3, Some("N.K = 2")).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("Q")), 3, Some("Y > 0")).unwrap();
    go.send(()).unwrap();
    let mut heard = Vec::new();
    for _ in 0..4 {
        let p = paused(&debugger);
        let f = top(&p);
        let name = f.origin.as_ref().map(|o| o.shown.ident.clone()).unwrap_or_default();
        heard.push((name, f.line.map(|l| l.0), p.failed.is_some()));
        resumed(&debugger, Action::Continue);
    }
    assert_eq!(thread.join().unwrap(), None);
    assert!(matches!(debugger.wait(Duration::ZERO).unwrap(), Some(Event::Ended)), "N.K = 1 passed by");
    let at = |name: &str, line, failed| (name.to_owned(), Some(line), failed);
    assert_eq!(heard, [at("P", 6, false), at("Q", 3, true), at("F", 5, false), at("TP", 3, false)]);
}

/// Verifies: [EXTENSION] RULES.md D1477. A condition that invokes a
/// function runs it as if not debugged. A breakpoint in the function
/// pauses nothing while the condition is judged, and the condition, false,
/// pauses nothing either. Called by the procedure itself, the function
/// pauses at its breakpoint as ever.
#[test]
fn a_condition_runs_what_it_invokes_undebugged() {
    let db = defined();
    let a = db.session("A");
    let (t, go, thread) = target(&db, "A", "BEGIN CALL Q (1); INSERT INTO T VALUES (F (2)); END");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Function, &named("F")), 5, None).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("Q")), 3, Some("F (Z) > 1000")).unwrap();
    go.send(()).unwrap();
    let p = paused(&debugger);
    assert_eq!(p.failed, None, "the condition was judged");
    assert_eq!((p.number, value(top(&p), "V")), (1, "2".to_owned()), "F of the INSERT, not of the condition");
    resumed(&debugger, Action::Continue);
    assert_eq!(thread.join().unwrap(), None);
    assert!(matches!(debugger.wait(Duration::ZERO).unwrap(), Some(Event::Ended)));
}

/// Verifies: [EXTENSION] RULES.md D1477, D1014. A conditional breakpoint
/// in a plain triggered action, judged in its frame of transition
/// variables alone, may invoke a function. The function runs undebugged,
/// its own breakpoint passed by, and reads the transition value given it.
/// Where the condition is false, for the first row, nothing pauses. Where
/// it is true, for the second, the action pauses with that row's value.
#[test]
fn a_plain_triggered_actions_condition_invokes_a_function() {
    let db = defined();
    let a = db.session("A");
    a.run("CREATE TABLE S (K INTEGER)").unwrap();
    a.run("CREATE TRIGGER TP AFTER INSERT ON S REFERENCING NEW ROW AS N FOR EACH ROW\nBEGIN ATOMIC\n  INSERT INTO T VALUES (N.K);\nEND")
        .unwrap();
    a.commit().unwrap();
    let (t, go, thread) = target(&db, "A", "INSERT INTO S VALUES (1), (2)");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Function, &named("F")), 5, None).unwrap();
    debugger.break_at(&a, (Kind::Trigger, &named("TP")), 3, Some("F (N.K) > 101")).unwrap();
    go.send(()).unwrap();
    let pause = paused(&debugger);
    let frame = top(&pause);
    let origin = frame.origin.as_ref().map(|o| (o.kind, o.shown.ident.clone()));
    assert_eq!(
        (pause.number, pause.failed.as_deref(), origin),
        (1, None, Some((Kind::Trigger, "TP".to_owned()))),
        "not F, and not the first row"
    );
    assert_eq!((frame.line.map(|l| l.0), value(frame, "N.K")), (Some(3), "2".to_owned()));
    resumed(&debugger, Action::Continue);
    assert_eq!(thread.join().unwrap(), None);
    assert!(matches!(debugger.wait(Duration::ZERO).unwrap(), Some(Event::Ended)), "nothing more paused");
    assert_eq!(keys(&a), ["1", "2"]);
}
