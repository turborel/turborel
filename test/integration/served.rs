//! END CONNECTION and CANCEL CONNECTION (RULES.md D42). The database's
//! owner reaches the connections of the server that serves it, through
//! the `ServedConnections` it registered.

use std::sync::{Arc, Mutex};

use turborel::db::{ConnectionUser, Database, ServedConnections};
use turborel::error::Code;

use crate::common::exec;

/// A test-local `ServedConnections` (RULES.md D6) serving the connections
/// 1 and 2, and keeping what it was asked.
#[derive(Clone, Default)]
struct Asked(Arc<Mutex<Vec<String>>>);

impl Asked {
    fn served(&self, what: &str, id: u64) -> bool {
        self.0.lock().unwrap().push(format!("{what} {id}"));
        id <= 2
    }
}

impl ServedConnections for Asked {
    fn name(&self) -> &'static str {
        "asked"
    }
    fn end(&self, id: u64) -> bool {
        self.served("end", id)
    }
    fn cancel(&self, id: u64) -> bool {
        self.served("cancel", id)
    }
}

/// A test-local `ServedConnections` (RULES.md D6) that tells whose each
/// connection is. Connection 1 is OWNER's, 2 CAROL's, 3 ADM2's, 4 still
/// logging in, and no other is served.
#[derive(Clone, Default)]
struct Told(Asked);

impl ServedConnections for Told {
    fn name(&self) -> &'static str {
        "told"
    }
    fn end(&self, id: u64) -> bool {
        self.0.served("end", id) || id <= 4
    }
    fn cancel(&self, id: u64) -> bool {
        self.0.served("cancel", id) || id <= 4
    }
    fn user_of(&self, id: u64) -> ConnectionUser {
        match id {
            1 => ConnectionUser::User("OWNER".to_owned()),
            2 => ConnectionUser::User("CAROL".to_owned()),
            3 => ConnectionUser::User("ADM2".to_owned()),
            4 => ConnectionUser::LoggingIn,
            _ => ConnectionUser::Untold,
        }
    }
}

/// The SQLSTATE and the position of `sql`'s failure in `s`.
fn refused(s: &turborel::db::Session, sql: &str) -> (String, Option<usize>) {
    let e = s.run(sql).unwrap_err();
    (e.sqlstate().as_str().to_owned(), e.pos)
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §22.1, Table 23]; [DESIGN]
/// RULES.md D42, D43. The owner ends a served connection, or cancels what
/// it runs, by its ID, through what the server registered; in a
/// transaction too, which goes on. It is refused by any but the owner (SQLCODE
/// -104), nothing asked; an ID no connection has, or any with no server
/// registered (SQLSTATE 08003), its position given.
#[test]
fn the_owner_ends_and_cancels_served_connections() {
    let db = Database::new();
    db.create_user("ANN", b"").unwrap();
    let ann = db.session("ANN");
    assert_eq!(refused(&ann, "END CONNECTION 1"), ("08003".to_owned(), Some(15)), "no server");
    let asked = Asked::default();
    db.set_served_connections(Box::new(asked.clone())).unwrap();
    assert_eq!(exec(&db.session("BOB"), "CANCEL CONNECTION 1"), Err(Code::Privilege), "not the owner");
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER)").unwrap();
    exec(&ann, "INSERT INTO T VALUES (1)").unwrap();
    exec(&ann, "END CONNECTION 1").unwrap();
    exec(&ann, "cancel connection 2;").unwrap();
    assert!(ann.transaction().is_some(), "in a transaction, which goes on");
    assert_eq!(refused(&ann, "CANCEL CONNECTION 3").0, "08003");
    assert_eq!(*asked.0.lock().unwrap(), ["end 1", "cancel 2", "cancel 3"]);
    ann.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D42, R-ERR-1. END CONNECTION and CANCEL
/// CONNECTION are refused as a Format broken (SQLCODE -102) without their
/// `<connection identifier>`, with one not an `<unsigned integer>`, or with
/// more after it; one past the largest is refused (-900). CANCEL is no
/// key word, so a column may be named so.
#[test]
fn connection_statements_are_refused_saying_why() {
    let db = Database::new();
    let s = db.session("ANN");
    for wrong in ["END CONNECTION", "END CONNECTION X", "CANCEL CONNECTION 1.5", "END 1", "END CONNECTION 1 2"] {
        assert_eq!(exec(&s, wrong), Err(Code::Syntax), "{wrong}");
    }
    assert_eq!(exec(&s, "CANCEL CONNECTION 99999999999999999999"), Err(Code::Unsupported));
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (CANCEL INTEGER)").unwrap();
    exec(&s, "INSERT INTO T (CANCEL) VALUES (1)").unwrap();
    assert_eq!(exec(&s, "CANCEL T"), Err(Code::Syntax), "a word alone");
}

/// Verifies: [EXTENSION] RULES.md D2746, D2748. A holder of USER_ADMIN ends
/// and cancels the connections of a user it manages. It is refused, SQLCODE
/// -104 and SQLSTATE 42T01, nothing asked, those of the owner and of
/// another holder, and one still logging in. One not served is told so
/// (08003), and a server that tells no user gives a holder nothing to ask
/// (08003), though it serves the connection. The owner ends any.
#[test]
fn a_holder_ends_the_connections_of_the_users_it_manages() {
    let db = Database::new();
    for user in ["OWNER", "ADM", "ADM2", "CAROL"] {
        db.create_user(user, b"").unwrap();
    }
    crate::roles::committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm, adm2"]);
    let told = Told::default();
    db.set_served_connections(Box::new(told.clone())).unwrap();
    let adm = db.session("ADM");
    exec(&adm, "END CONNECTION 2").unwrap();
    exec(&adm, "CANCEL CONNECTION 2").unwrap();
    for sql in ["END CONNECTION 1", "CANCEL CONNECTION 1", "END CONNECTION 3", "END CONNECTION 4"] {
        assert_eq!(refused(&adm, sql).0, "42T01", "{sql}");
    }
    assert_eq!(refused(&adm, "END CONNECTION 9").0, "08003");
    exec(&db.session("OWNER"), "END CONNECTION 1").unwrap();
    assert_eq!(*told.0.0.lock().unwrap(), ["end 2", "cancel 2", "end 1"]);
    let asked = Asked::default();
    db.set_served_connections(Box::new(asked.clone())).unwrap();
    assert_eq!(refused(&adm, "END CONNECTION 2").0, "08003", "no user told");
    assert!(asked.0.lock().unwrap().is_empty(), "nothing asked");
}

/// Verifies: [EXTENSION] RULES.md D3060, D3062, D3065. A holder of
/// USER_ADMIN is refused, SQLSTATE 42T01, nothing asked, the connections
/// of a user the owner protects, and of one granted a role the holder
/// lacks. It ends them again once the user is protected no more and the
/// role is revoked. The owner ends them throughout.
#[test]
fn a_holder_ends_no_connection_of_a_user_beyond_its_reach() {
    let db = Database::new();
    for user in ["OWNER", "ADM", "ADM2", "CAROL"] {
        db.create_user(user, b"").unwrap();
    }
    crate::roles::committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm", "CREATE ROLE AUDIT"]);
    let told = Told::default();
    db.set_served_connections(Box::new(told.clone())).unwrap();
    let adm = db.session("ADM");
    db.set_protected("CAROL", true).unwrap();
    assert_eq!(refused(&adm, "END CONNECTION 2").0, "42T01", "protected");
    db.set_protected("CAROL", false).unwrap();
    crate::roles::committed(&db, "OWNER", &["GRANT AUDIT TO carol"]);
    assert_eq!(refused(&adm, "CANCEL CONNECTION 2").0, "42T01", "a role ADM lacks");
    exec(&db.session("OWNER"), "CANCEL CONNECTION 2").unwrap();
    crate::roles::committed(&db, "OWNER", &["REVOKE AUDIT FROM carol CASCADE"]);
    exec(&adm, "END CONNECTION 2").unwrap();
    assert_eq!(*told.0.0.lock().unwrap(), ["cancel 2", "end 2"]);
}
