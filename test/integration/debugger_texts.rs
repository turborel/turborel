//! \[EXTENSION\] The text a debugger's lines count in (RULES.md D1475).
//! ROUTINES.ROUTINE_TEXT and TRIGGERS.TRIGGER_TEXT show the whole text of a
//! definition as written, with no bound on its length, to a user who may
//! debug it, and `Debugger::text` gives it to a debugger. A breakpoint's
//! line and a frame's place count in it.

use turborel::db::{Database, Session};
use turborel::debugger::{Action, Kind};
use turborel::error::Code;
use turborel::value::Value;

use crate::common::debugged::{defined, named, paused, resumed, target, top};

/// The values of the one column of `query` in `s`, null as none.
fn texts(s: &Session, query: &str) -> Vec<Option<String>> {
    let mut c = s.open_cursor(query).unwrap();
    let mut out = Vec::new();
    while let Some(row) = c.fetch().unwrap() {
        out.push(row.first().filter(|v| !matches!(v, Value::Null)).map(ToString::to_string));
    }
    out
}

/// The ROUTINE_TEXT of A's routine `name`, as `s` is shown it.
fn routine_text(s: &Session, name: &str) -> Option<String> {
    let query = format!("SELECT ROUTINE_TEXT FROM INFORMATION_SCHEMA.ROUTINES WHERE ROUTINE_SCHEMA = 'A' AND ROUTINE_NAME = '{name}'");
    texts(s, &query).into_iter().next().flatten()
}

/// `defined`, with the user B granted EXECUTE on P and DEBUG on F, and
/// INSERT on T, and the trigger TR on T.
fn granted() -> Database {
    let db = defined();
    let a = db.session("A");
    a.run("GRANT EXECUTE ON PROCEDURE P TO B").unwrap();
    a.run("GRANT DEBUG ON FUNCTION F TO B").unwrap();
    a.run("GRANT INSERT ON T TO B").unwrap();
    a.run("CREATE TABLE U (K INTEGER)").unwrap();
    a.run("CREATE TRIGGER TR AFTER INSERT ON T REFERENCING NEW ROW AS N FOR EACH ROW\nBEGIN ATOMIC\n  INSERT INTO U VALUES (N.K);\nEND")
        .unwrap();
    a.commit().unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md D1475, D1008. ROUTINE_TEXT is shown to
/// the owner of a routine and to a holder of DEBUG on it, and is null to a
/// user who may only execute it. TRIGGER_TEXT is shown to the owner of the
/// trigger's schema and is null to a user who sees the trigger by a
/// privilege on its table. Each is the text the debugger gives, and its
/// lines are the definition's as written.
#[test]
fn a_definitions_text_is_shown_to_who_may_debug_it() {
    let db = granted();
    let (a, b) = (db.session("A"), db.session("B"));
    let p = routine_text(&a, "P").unwrap();
    assert_eq!(p.lines().nth(4), Some("  SET Y = X * 2;"), "{p}");
    assert_eq!(routine_text(&b, "P"), None, "EXECUTE alone");
    assert_eq!(routine_text(&b, "F"), routine_text(&a, "F"), "DEBUG held");
    assert!(routine_text(&b, "F").is_some());
    let trigger = "SELECT TRIGGER_TEXT FROM INFORMATION_SCHEMA.TRIGGERS WHERE TRIGGER_NAME = 'TR'";
    let tr = texts(&a, trigger);
    assert_eq!(tr.len(), 1);
    assert!(tr.first().cloned().flatten().is_some_and(|t| t.lines().nth(2) == Some("  INSERT INTO U VALUES (N.K);")), "{tr:?}");
    assert_eq!(texts(&b, trigger), [None], "a privilege on the table alone");
    let other = db.session("A");
    let debugger = a.attach(&other.debug_target()).unwrap();
    assert_eq!(debugger.text(&a, (Kind::Procedure, &named("P"))).unwrap().1, p);
    assert_eq!(Some(debugger.text(&a, (Kind::Trigger, &named("TR"))).unwrap().1), tr.first().cloned().flatten());
    let b_other = db.session("B");
    let b_debugger = b.attach(&b_other.debug_target()).unwrap();
    assert_eq!(b_debugger.text(&b, (Kind::Procedure, &named("P"))).unwrap_err().code, Code::Privilege, "no DEBUG on P");
    let (specific, f) = b_debugger.text(&b, (Kind::Function, &named("F"))).unwrap();
    assert_eq!((specific.auth.as_str(), Some(f)), ("A", routine_text(&a, "F")));
    let none = debugger.text(&a, (Kind::Procedure, &named("NONE"))).unwrap_err();
    assert_eq!(none.code, Code::SyntaxRule, "no such routine");
}

/// Verifies: [EXTENSION] RULES.md D1475. ROUTINE_TEXT has no bound on its
/// length. A definition longer than CHARACTER_DATA holds is shown whole,
/// though its ROUTINE_DEFINITION is null.
#[test]
fn a_long_definitions_text_is_shown_whole() {
    let db = defined();
    let a = db.session("A");
    let body = "  SET S = 'x';\n".repeat(2500);
    let text = format!("CREATE PROCEDURE LONG_ONE () CONTAINS SQL\nBEGIN\n  DECLARE S CHARACTER VARYING(1);\n{body}END");
    a.run(&text).unwrap();
    a.commit().unwrap();
    let shown = routine_text(&a, "LONG_ONE").unwrap();
    assert!(shown.chars().count() > 32_767, "{}", shown.len());
    assert!(shown.ends_with(&format!("{body}END")));
    let definition = "SELECT ROUTINE_DEFINITION FROM INFORMATION_SCHEMA.ROUTINES WHERE ROUTINE_NAME = 'LONG_ONE'";
    assert_eq!(texts(&a, definition), [None], "longer than CHARACTER_DATA");
}

/// Verifies: [EXTENSION] RULES.md D1475, D1003, D1007. A frame's place is
/// a character of the routine's text as ROUTINE_TEXT shows it, and its line
/// that text's line, so a client reads the statement paused at from it.
#[test]
fn a_frames_place_counts_in_the_routines_text() {
    let db = defined();
    let a = db.session("A");
    let text = routine_text(&a, "P").unwrap();
    let (t, go, thread) = target(&db, "A", "CALL P (3)");
    let debugger = a.attach(&t).unwrap();
    debugger.break_at(&a, (Kind::Procedure, &named("P")), 5, None).unwrap();
    go.send(()).unwrap();
    let p = paused(&debugger);
    let f = top(&p);
    let at: String = text.chars().skip(f.at.unwrap()).collect();
    assert!(at.starts_with("SET Y = X * 2;"), "{at}");
    let (line, column) = f.line.unwrap();
    let written = text.lines().nth(usize::try_from(line).unwrap() - 1).unwrap();
    assert_eq!(written.chars().skip(usize::try_from(column).unwrap() - 1).collect::<String>(), "SET Y = X * 2;");
    resumed(&debugger, Action::Continue);
    assert_eq!(thread.join().unwrap(), None);
}
