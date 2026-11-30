//! The routine debugger's fixtures, shared by its test modules
//! (RULES.md R-TEST-10). Schema A holds procedures and a function to debug,
//! a target session runs on a thread of its own, and a debugger hears its
//! pauses and resumes them by their numbers.

use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, DebugTarget, Debugger, Session};
use turborel::debugger::{Action, Event, Frame, Paused};
use turborel::value::{Decimal, Value};

/// How long a test waits for an event that comes.
pub const COMES: Duration = Duration::from_secs(20);

/// Schema A, owned by A, with T (K), procedures P and Q, and function F.
/// P's lines are numbered from its CREATE's.
pub fn defined() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let a = db.session("A");
    a.run(
        "CREATE PROCEDURE Q (IN Z INTEGER) MODIFIES SQL DATA\n\
         BEGIN\n\
         \x20 INSERT INTO T VALUES (Z + 1);\n\
         \x20 INSERT INTO T VALUES (Z + 2);\n\
         END",
    )
    .unwrap();
    a.run(
        "CREATE FUNCTION F (V INTEGER) RETURNS INTEGER CONTAINS SQL\n\
         BEGIN ATOMIC\n\
         \x20 DECLARE W INTEGER;\n\
         \x20 SET W = V + 100;\n\
         \x20 RETURN W;\n\
         END",
    )
    .unwrap();
    a.run(
        "CREATE PROCEDURE P (IN X INTEGER) MODIFIES SQL DATA\n\
         BEGIN\n\
         \x20 DECLARE Y INTEGER DEFAULT 0;\n\
         \x20 DECLARE C CURSOR FOR SELECT K FROM T;\n\
         \x20 SET Y = X * 2;\n\
         \x20 CALL Q (Y);\n\
         \x20 OPEN C;\n\
         \x20 INSERT INTO T VALUES (F (Y));\n\
         \x20 CLOSE C;\n\
         END",
    )
    .unwrap();
    a.commit().unwrap();
    db
}

/// The name `ident` of schema A.
pub fn named(ident: &str) -> QualifiedName {
    QualifiedName { auth: "A".to_owned(), ident: ident.to_owned() }
}

/// A target session of `user` on a thread of its own, its handle, and the
/// word that has it run `sql` and commit. The thread returns the SQLCODE
/// of the first of them that failed, if one did.
pub fn target(db: &Database, user: &str, sql: &'static str) -> (DebugTarget, Sender<()>, JoinHandle<Option<i32>>) {
    let (db, user) = (db.clone(), user.to_owned());
    let (handle, held) = channel();
    let (go, word) = channel::<()>();
    let thread = std::thread::spawn(move || {
        let s = db.session(&user);
        handle.send(s.debug_target()).unwrap();
        word.recv().unwrap();
        s.run(sql).and_then(|_| s.commit()).err().map(|e| e.sqlcode())
    });
    (held.recv().unwrap(), go, thread)
}

/// The next pause `debugger` hears of.
pub fn paused(debugger: &Debugger) -> Paused {
    match debugger.wait(COMES).unwrap() {
        Some(Event::Paused(p)) => p,
        other => panic!("not a pause: {other:?}"),
    }
}

/// The paused target of `debugger` told to go on as `action` says, from
/// the pause it is in (RULES.md D1478).
pub fn resumed(debugger: &Debugger, action: Action) {
    let pause = debugger.paused().unwrap().unwrap().number;
    debugger.resume(pause, action).unwrap();
}

/// The frame paused in.
pub fn top(p: &Paused) -> &Frame {
    p.frames.last().unwrap()
}

/// The value of `name` among the frame's parameters and variables.
pub fn value(f: &Frame, name: &str) -> String {
    f.parameters.iter().chain(&f.variables).find(|n| n.name == name).map(|n| n.value.to_string().trim().to_owned()).unwrap()
}

/// The exact number `n`.
pub fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// The keys of T, in order.
pub fn keys(s: &Session) -> Vec<String> {
    let mut c = s.open_cursor("SELECT K FROM T ORDER BY K").unwrap();
    let mut out = Vec::new();
    while let Some(row) = c.fetch().unwrap() {
        out.push(row.iter().map(ToString::to_string).collect::<String>());
    }
    out
}
