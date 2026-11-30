//! Each way a session starts work, counted under its user's STATEMENT
//! LIMIT (RULES.md D1486). Past the limit each is refused. A statement run
//! within one counted, as EXECUTE runs what it names, takes no place more.

use std::sync::Arc;
use std::thread::{self, JoinHandle};

use turborel::db::{Database, Session};
use turborel::error::{Code, Result};
use turborel::params::Params;

use crate::common::{dynamic_host, exec, rows, set_text, until_waiting};
use crate::user_limits::waited_for;

/// BOB's statement, run on a thread of its own, which waits for the lock
/// on `T` its owner holds and then commits.
fn bob_waits(db: &Arc<Database>) -> JoinHandle<std::result::Result<(), Code>> {
    let db = Arc::clone(db);
    thread::spawn(move || {
        let s = db.session("BOB");
        let done = exec(&s, "INSERT INTO OWNER.T VALUES (1)").map(|_| ());
        s.commit().unwrap();
        done
    })
}

/// The code `r` failed with, if it did.
fn code<T>(r: Result<T>) -> Option<Code> {
    r.err().map(|e| e.code)
}

/// BOB's `sql`, EXECUTE IMMEDIATE of a host variable holding `text`.
fn immediately(bob: &Session, text: &str) -> Result<turborel::db::Completion> {
    let mut p = dynamic_host();
    set_text(&mut p, text);
    bob.execute("EXECUTE IMMEDIATE TEXT", &mut p)
}

/// Verifies: [EXTENSION] RULES.md D1486. While BOB's one statement its
/// STATEMENT LIMIT allows waits for a lock, each other way BOB's session
/// starts work is refused (SQLCODE -918). They are EXECUTE IMMEDIATE,
/// EXECUTE of a statement prepared, EXECUTE GQL, a prepared statement run
/// by the API, and the API's prepare, cursor declared, plan explained and
/// physical plan. They are a table resealed, its own schema made, EXPLAIN
/// run directly, and a cursor opened directly. MC/DC of each is its place
/// refused here against taken in the next test.
#[test]
fn each_way_a_session_starts_work_is_refused_past_the_limit() {
    let (db, owner) = waited_for();
    let bob = db.session("BOB");
    let api = bob.prepare("INSERT INTO OWNER.T VALUES (3)").unwrap();
    let mut p = dynamic_host();
    set_text(&mut p, "INSERT INTO OWNER.T VALUES (4)");
    bob.execute("PREPARE S FROM TEXT", &mut p).unwrap();
    bob.commit().unwrap();
    let waiting = bob_waits(&db);
    until_waiting(&db, 1);
    let refused = [
        ("EXECUTE IMMEDIATE", code(immediately(&bob, "INSERT INTO OWNER.T VALUES (2)"))),
        ("EXECUTE", code(bob.run("EXECUTE S"))),
        ("EXECUTE GQL", code(bob.run("EXECUTE GQL ON GRAPH G 'MATCH (a) RETURN a'"))),
        ("execute_prepared", code(bob.execute_prepared(&api, &[]))),
        ("prepare", code(bob.prepare("INSERT INTO OWNER.T VALUES (5)"))),
        ("declare_cursor", code(bob.declare_cursor("DECLARE C CURSOR FOR SELECT K FROM OWNER.T"))),
        ("explain", code(bob.explain("SELECT K FROM OWNER.T", &Params::new()))),
        ("physical_plan", code(bob.physical_plan("SELECT K FROM OWNER.T", &Params::new()))),
        ("reseal_table", code(bob.reseal_table("OWNER.T"))),
        ("own schema", code(bob.direct("CREATE SCHEMA AUTHORIZATION BOB"))),
        ("EXPLAIN", code(bob.direct("EXPLAIN SELECT K FROM OWNER.T"))),
        ("a query", code(bob.direct("SELECT K FROM OWNER.T"))),
    ];
    for (path, got) in refused {
        assert_eq!(got, Some(Code::Resources), "{path}");
    }
    owner.rollback().unwrap();
    assert_eq!(waiting.join().unwrap(), Ok(()));
}

/// Verifies: [EXTENSION] RULES.md D1486. Under a STATEMENT LIMIT of 1 with
/// nothing else running, EXECUTE IMMEDIATE, EXECUTE of a statement
/// prepared and a prepared statement run by the API each run, the
/// statement they run taking no place more than theirs. So do the API's
/// prepare, cursor declared and plan explained, and its own schema made.
/// Once each ends its place is free, so the next runs.
#[test]
fn a_statement_run_within_a_counted_one_takes_no_place_more() {
    let (db, owner) = waited_for();
    owner.rollback().unwrap();
    let bob = db.session("BOB");
    immediately(&bob, "INSERT INTO OWNER.T VALUES (1)").unwrap();
    let mut p = dynamic_host();
    set_text(&mut p, "INSERT INTO OWNER.T VALUES (2)");
    bob.execute("PREPARE S FROM TEXT", &mut p).unwrap();
    bob.run("EXECUTE S").unwrap();
    let api = bob.prepare("INSERT INTO OWNER.T VALUES (3)").unwrap();
    bob.execute_prepared(&api, &[]).unwrap();
    bob.declare_cursor("DECLARE C CURSOR FOR SELECT K FROM OWNER.T").unwrap();
    bob.explain("SELECT K FROM OWNER.T", &Params::new()).unwrap();
    assert_eq!(rows(&bob, "SELECT K FROM OWNER.T ORDER BY K"), Ok(vec!["1".to_owned(), "2".to_owned(), "3".to_owned()]));
    bob.commit().unwrap();
    bob.direct("CREATE SCHEMA AUTHORIZATION BOB").unwrap();
    bob.commit().unwrap();
}
