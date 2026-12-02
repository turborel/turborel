//! A user's default role and the role a connection names, over a real
//! connection (RULES.md D2603 to D2606). A session begins with its user's
//! default role; a Hello's `role` sets a role held and refuses one not
//! held with 0P000, before Ready; Reset sets it again; ChangeUser begins
//! the new user's default and sets the role it names; a default role passed
//! over is told by a notice of 01T03.

use std::net::TcpStream;

use turborel::db::Database;
use turborel_client::connection::{Connection, Trust};
use turborel_client::told::Offer;

use crate::common::{Running, rows, start, state};

/// A database owned by OWNER, with users B and C; role R, granted to B
/// alone, holding SELECT on X.T, of one row; and B's default role R.
fn database() -> Database {
    let db = Database::new();
    for user in ["OWNER", "B", "C"] {
        db.create_user(user, b"x").unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    for (auth, sql) in
        [("X", "INSERT INTO T VALUES (1)"), ("OWNER", "CREATE ROLE R"), ("OWNER", "GRANT R TO B"), ("X", "GRANT SELECT ON T TO R")]
    {
        let s = db.session(auth);
        s.run(sql).unwrap();
        s.commit().unwrap();
    }
    db.set_default_role("B", Some("R")).unwrap();
    db
}

/// A connection to `server` as `user`, naming the role `role`.
fn as_role(server: &Running, user: &str, role: &str) -> turborel_client::connection::Result<Connection<TcpStream>> {
    let stream = TcpStream::connect(server.address).unwrap();
    Connection::open_offering(stream, (user, &mut Trust), Offer::default().role(role))
}

/// The session's CURRENT_USER and CURRENT_ROLE, as `USER,ROLE`, its
/// transaction then committed.
fn who(c: &mut Connection<TcpStream>) -> String {
    let shown = rows(&c.query("VALUES (CURRENT_USER, CURRENT_ROLE)").unwrap()).concat();
    c.query("COMMIT").unwrap();
    shown
}

/// Verifies: [EXTENSION] RULES.md D2603. A user granted only a role, its
/// default, signs in and reads by it at once; another signs in with none.
#[test]
fn a_user_signs_in_with_its_default_role() {
    let db = database();
    let server = start(&db, &[]);
    let mut b = server.connect("B");
    assert_eq!(who(&mut b), "B,R");
    assert_eq!(rows(&b.query("SELECT K FROM X.T").unwrap()), ["1"]);
    assert_eq!(b.take_notices().len(), 0, "nothing to tell");
    let mut c = server.connect("C");
    assert_eq!(who(&mut c), "C,NULL");
}

/// Verifies: [EXTENSION] RULES.md D2605. A Hello's `role` of a role held
/// is set before Ready, its privileges at once, and Reset sets it again; of
/// a role not held, or no role, the login is refused with 0P000 and the
/// connection ends cleanly, the server still serving others.
#[test]
fn a_role_named_at_sign_in_is_set_or_refused() {
    let db = database();
    {
        let s = db.session("OWNER");
        s.run("CREATE ROLE S").unwrap();
        s.run("GRANT S TO B").unwrap();
        s.commit().unwrap();
    }
    let server = start(&db, &[]);
    let mut b = as_role(&server, "B", "S").unwrap();
    assert_eq!(who(&mut b), "B,S", "named over the default");
    b.query("SET ROLE NONE").unwrap();
    b.reset().unwrap();
    assert_eq!(who(&mut b), "B,S", "Reset sets it again");
    for (user, role) in [("C", "R"), ("C", "NONE_SUCH"), ("B", "")] {
        let refused = as_role(&server, user, role).err().unwrap();
        assert_eq!(state(&refused).0, "0P000", "{user} {role:?}: {refused}");
    }
    let mut c = server.connect("C");
    assert_eq!(who(&mut c), "C,NULL", "still serving");
}

/// Verifies: [EXTENSION] RULES.md D2604. A default role revoked is passed
/// over. The login is taken with no role, and a notice of 01T03, a
/// warning naming the role, of severity WARNING in its tail as every
/// Notice's with `diagnostics`, is told before Ready, and again at Reset.
/// A client not granted notices is told nothing.
#[test]
fn a_default_role_passed_over_is_told_at_sign_in() {
    let db = database();
    let s = db.session("OWNER");
    s.run("REVOKE R FROM B CASCADE").unwrap();
    s.commit().unwrap();
    let server = start(&db, &[]);
    let mut b = server.connect("B");
    let told = b.take_notices();
    assert_eq!(told.iter().map(|n| n.sqlstate.as_str()).collect::<Vec<_>>(), ["01T03"], "{told:?}");
    assert!(told[0].message.contains("default role R of B"), "{}", told[0].message);
    assert_eq!(told[0].diagnostics.severity.as_deref(), Some("WARNING"), "its severity, as every Notice's");
    assert_eq!(who(&mut b), "B,NULL");
    b.reset().unwrap();
    assert_eq!(b.take_notices().iter().map(|n| n.sqlstate.clone()).collect::<Vec<_>>(), ["01T03"], "again at Reset");
    let stream = TcpStream::connect(server.address).unwrap();
    let mut deaf = Connection::open_offering(stream, ("B", &mut Trust), Offer::none()).unwrap();
    assert_eq!(deaf.take_notices().len(), 0);
}

/// Verifies: [EXTENSION] RULES.md D2606. ChangeUser begins the new user's
/// session with its default role, not the role the Hello named; a role it
/// names is set, and Reset after sets that one; a role it names that the
/// new user does not hold refuses it with 0P000 and ends the connection.
#[test]
fn change_user_begins_the_new_users_role() {
    let db = database();
    {
        let s = db.session("OWNER");
        s.run("CREATE ROLE P").unwrap();
        s.run("GRANT P TO PUBLIC").unwrap();
        s.commit().unwrap();
    }
    let server = start(&db, &[]);
    let mut c = as_role(&server, "C", "P").unwrap();
    assert_eq!(who(&mut c), "C,P");
    c.change_user("B", &mut Trust).unwrap();
    assert_eq!(who(&mut c), "B,R", "B's default, not C's role");
    c.change_user_as("C", &mut Trust, Some("P")).unwrap();
    assert_eq!(who(&mut c), "C,P");
    c.query("SET ROLE NONE").unwrap();
    c.reset().unwrap();
    assert_eq!(who(&mut c), "C,P", "the ChangeUser's role, set again");
    let refused = c.change_user_as("C", &mut Trust, Some("R")).unwrap_err();
    assert_eq!(state(&refused).0, "0P000", "{refused}");
    assert!(c.ping().is_err(), "the connection ended");
}
