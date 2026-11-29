//! How a session's last transaction ends as the session ends, its client
//! gone or terminating it [ISO/IEC 9075:1992 §20.1 GR2a]. As
//! SESSION.COMMIT_AT_END says, but rolled back once an unrecoverable
//! error failed a statement of it (RULES.md D1415).

use turborel::db::{Database, Session};
use turborel::error::Code;

use crate::common::{exec, rows};

/// Schema E, T with rows 1 and 2 committed, V 0 in each.
fn setup() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION E CREATE TABLE T (K INTEGER PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("E");
    s.run("INSERT INTO T VALUES (1, 0), (2, 0)").unwrap();
    s.commit().unwrap();
    db
}

/// T's V of row 1, as a new session reads it.
fn first(db: &Database) -> Vec<String> {
    rows(&db.session("E"), "SELECT V FROM T WHERE K = 1").unwrap()
}

/// A session of `db` that set row 1's V to 10, then had a statement fail
/// on row 2, which another session is changing, refused at once as LOCKS.WAIT
/// is OFF (SQLCODE -911, SQLSTATE TB911), the statement alone undone.
fn conflicted(db: &Database) -> Session {
    let a = db.session("E");
    exec(&a, "UPDATE T SET V = 10 WHERE K = 1").unwrap();
    let b = db.session("E");
    exec(&b, "UPDATE T SET V = 20 WHERE K = 2").unwrap();
    assert_eq!(exec(&a, "UPDATE T SET V = 10 WHERE K = 2").err(), Some(Code::Conflict));
    b.rollback().unwrap();
    assert!(a.transaction().is_some(), "the transaction goes on");
    a
}

/// Verifies: [ISO/IEC 9075:1992 §20.1 GR2a] "If an unrecoverable error has
/// occurred ... then a <rollback statement> is performed"; [DESIGN] RULES.md
/// D1415. A transaction a conflict refused (SQLSTATE TB911) failed a
/// statement of is rolled back as its session ends, by `Session::end` as a
/// server ends a session its client terminates and as the session is
/// dropped, though SESSION.COMMIT_AT_END is ON; one a recoverable error
/// failed a statement of (a data exception) is still committed. A
/// regression test. The conflict's transaction was once committed, its client
/// having taken it for failed.
#[test]
fn a_transaction_a_conflict_failed_is_rolled_back_as_its_session_ends_20_1() {
    let db = setup();
    let ended = conflicted(&db);
    ended.end().unwrap();
    assert_eq!(ended.transaction(), None);
    assert_eq!(first(&db), ["0"], "rolled back by its end");
    drop(ended);
    drop(conflicted(&db));
    assert_eq!(first(&db), ["0"], "rolled back as it was dropped");

    let recovered = db.session("E");
    exec(&recovered, "UPDATE T SET V = 30 WHERE K = 1").unwrap();
    assert_eq!(exec(&recovered, "UPDATE T SET V = 1 / 0 WHERE K = 2").err(), Some(Code::Data));
    recovered.end().unwrap();
    assert_eq!(first(&db), ["30"], "committed as SESSION.COMMIT_AT_END says");
}
