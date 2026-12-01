//! A user's limits, as a server enforces and shows them (RULES.md D1485,
//! D1486). A login past its user's CONNECTION LIMIT is refused as one past
//! SERVER.MAX_CONNECTIONS is, and CONNECTIONS shows each connection's
//! user's limits.

use turborel::db::{Database, UserLimits};
use turborel_client::connection::{self, Trust};

use crate::common::{rows, start, state};

/// A database owned by OWNER, with BOB of `limits`.
fn limited(limits: UserLimits) -> Database {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.create_user_limited("BOB", b"x", limits).unwrap();
    db
}

/// BOB's CONNECTION LIMIT of `n`.
fn connections(n: u32) -> UserLimits {
    UserLimits { connections: Some(n), ..UserLimits::default() }
}

/// Verifies: [EXTENSION] RULES.md D1486. A login of BOB past its CONNECTION
/// LIMIT of 2 is refused (SQLSTATE 08004), saying so, and counted in
/// SERVER's REFUSED, while another user's login is taken. Once one of
/// BOB's connections ends, its next login is taken. A limit lowered to 1
/// leaves both connections open, and the next login is refused until one
/// ends. A limit of 0 refuses each login. MC/DC of the refusal is the
/// user's connections at its limit (refused) against below it (taken).
#[test]
fn a_login_past_its_users_connection_limit_is_refused() {
    let db = limited(connections(2));
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let first = server.connect("BOB");
    let mut second = server.connect("BOB");
    let refused = connection::connect(server.address, "BOB", &mut Trust).err().unwrap();
    assert_eq!(state(&refused).0, "08004");
    assert!(refused.to_string().contains("CONNECTION LIMIT"), "{refused}");
    let _other = server.connect("CAROL");
    let counted = "SELECT REFUSED FROM INFORMATION_SCHEMA.SERVER";
    assert_eq!(rows(&owner.query(counted).unwrap()), ["1"]);
    first.terminate().unwrap();
    let mut third = server.connect("BOB");
    db.set_user_limits("BOB", connections(1)).unwrap();
    third.ping().unwrap();
    second.ping().unwrap();
    assert!(connection::connect(server.address, "BOB", &mut Trust).is_err(), "lowered below what it holds");
    second.terminate().unwrap();
    assert!(connection::connect(server.address, "BOB", &mut Trust).is_err(), "still at the limit");
    third.terminate().unwrap();
    server.connect("BOB").terminate().unwrap();
    db.set_user_limits("BOB", connections(0)).unwrap();
    assert!(connection::connect(server.address, "BOB", &mut Trust).is_err(), "a limit of 0");
}

/// Verifies: [EXTENSION] RULES.md D1486. A ChangeUser to BOB, at its
/// CONNECTION LIMIT of 1, is refused (SQLSTATE 08004) and the connection
/// ends. A ChangeUser of BOB's own connection to BOB is taken, its own
/// connection not counted.
#[test]
fn a_change_user_past_the_users_connection_limit_is_refused() {
    let db = limited(connections(1));
    let server = start(&db, &[]);
    let mut bob = server.connect("BOB");
    bob.change_user("BOB", &mut Trust).unwrap();
    assert_eq!(bob.authorization(), "BOB");
    let mut other = server.connect("CAROL");
    assert_eq!(state(&other.change_user("BOB", &mut Trust).unwrap_err()).0, "08004");
    bob.ping().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D1485. CONNECTIONS shows each
/// connection's user's limits, null where it has none, as ALTER USER last
/// set them.
#[test]
fn connections_show_their_users_limits() {
    let db = limited(UserLimits { connections: Some(3), statements: Some(2), workers: Some(0) });
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let _bob = server.connect("BOB");
    let shown = "SELECT USER_NAME, CONNECTION_LIMIT, STATEMENT_LIMIT, WORKER_LIMIT FROM INFORMATION_SCHEMA.CONNECTIONS ORDER BY ID";
    assert_eq!(rows(&owner.query(shown).unwrap()), ["OWNER,NULL,NULL,NULL", "BOB,3,2,0"]);
    owner.query("COMMIT").unwrap();
    owner.query("ALTER USER BOB NO STATEMENT LIMIT").unwrap();
    assert_eq!(rows(&owner.query(shown).unwrap()), ["OWNER,NULL,NULL,NULL", "BOB,3,NULL,0"]);
}
