//! How a connection ends at the server's word. It is ended by its
//! operator, by its user dropped, or by idling in a transaction too long.
//! The tests also cover how a statement ends once its client is gone.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::time::Duration;

use turborel::db::Database;
use turborel::value::Value;
use turborel_client::connection::{self, Trust};
use turborel_protocol::{CancelKey, Completed, Failure, HEADER, Reply, Request, header};
use turborel_server::cluster::bound::unbound;
use turborel_server::settings::IDLE_IN_TRANSACTION_TIMEOUT_MS;

use crate::common::{Running, done, rows, start, state};

/// The ID of the connection of `user` that `server` serves.
fn id_of(server: &Running, user: &str) -> u64 {
    server.operator.connections().into_iter().find(|(_, u)| u.as_deref() == Some(user)).unwrap().0
}

/// The rows of `table`, as `user` counts them in a session of its own,
/// embedded in the program that serves `db`.
fn count(db: &Database, user: &str, table: &str) -> String {
    let session = db.session(user);
    let mut cursor = session.open_cursor(&format!("SELECT COUNT(*) FROM {table}")).unwrap();
    let row = cursor.fetch().unwrap().unwrap();
    drop(cursor);
    session.rollback().unwrap();
    let [Value::Exact(n)] = row.as_slice() else { panic!("{row:?}") };
    n.to_string()
}

/// How many connections the test of the rows of ended connections ends.
const ENDED: usize = 200;

/// Verifies: [DESIGN] RULES.md D42. A connection its operator ended is
/// no longer listed once its client has read why it closed, so a client
/// that finds it lost and looks again never finds it, nor ends it in
/// another's place.
///
/// Regression test (R-TEST-7). The row went only as the socket shut down,
/// after the reply telling why, so a client that read it could find the
/// row a moment after and an operator end it again, ending none.
#[test]
fn a_connection_ended_is_not_listed_once_its_client_is_told() {
    let db = Database::new();
    let server = start(&db, &[]);
    for _ in 0..ENDED {
        let mut x = server.connect("X");
        assert!(server.operator.end(id_of(&server, "X")));
        let ended = x.query("VALUES 1").unwrap_err();
        assert_eq!(state(&ended), ("08006", -919));
        assert_eq!(server.operator.connections(), Vec::new(), "none listed");
    }
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §20.1 GR2a]; [DESIGN] RULES.md
/// D42, D44. An operator ends a connection by its ID. One idle is closed,
/// told so (SQLSTATE 08006), its transaction rolled back. One whose
/// statement waits for a lock has it canceled, then is closed, so the
/// lock is no longer waited for. The others go on. An ID of none served
/// ends nothing.
#[test]
fn an_operator_ends_a_connection() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let mut x = server.connect("X");
    let mut y = server.connect("Y");
    x.query("INSERT INTO T VALUES (1)").unwrap();
    assert!(server.operator.end(id_of(&server, "X")));
    let ended = x.query("VALUES 1").unwrap_err();
    assert_eq!(state(&ended), ("08006", -919));
    assert!(ended.message.contains("operator ended the connection"), "{}", ended.message);
    assert!(x.is_lost());
    assert_eq!(count(&db, "X", "T"), "0", "rolled back");
    assert_eq!(rows(&y.query("VALUES 1").unwrap()), ["1"], "the other goes on");
    let holder = db.session("X");
    holder.run("INSERT INTO T VALUES (2)").unwrap();
    let mut waiting = server.raw();
    waiting.hello("X");
    waiting.send(&Request::Query { sql: "DELETE FROM T".into(), ends: false, attributes: Vec::new(), multi: false });
    let id = id_of(&server, "X");
    assert!(server.operator.end(id));
    let mut last = None;
    while let Some(reply) = waiting.receive() {
        last = Some(reply);
    }
    let Some(Reply::Error(failure)) = last else { panic!("{last:?}") };
    assert_eq!(state(&failure), ("08006", -919), "{failure:?}");
    holder.commit().unwrap();
    assert_eq!(count(&db, "X", "T"), "1", "the DELETE never ran, or was canceled");
    assert!(!server.operator.end(id), "gone");
    assert!(!server.operator.end(999));
    y.terminate().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §20.1 GR2a, §22.1 Table 23];
/// [DESIGN] RULES.md D42, D43, D44. In SQL, the database's owner cancels
/// what another connection runs by its ID, by CANCEL CONNECTION. That
/// connection's statement fails (SQLCODE -920), and its session goes on.
/// The owner ends it by END CONNECTION, and that connection is closed
/// (SQLSTATE 08006) and rolled back. Each works in the owner's own
/// transaction too, which goes on. Ending its own connection, the owner's
/// is ended so. Another user is refused (SQLCODE -104). An ID of none
/// served is refused (SQLSTATE 08003), the owner's connection going on.
#[test]
fn the_owner_ends_and_cancels_connections_in_sql() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER) GRANT SELECT ON T TO PUBLIC").unwrap();
    let filling = db.session("X");
    for k in 0..100 {
        filling.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
    }
    filling.commit().unwrap();
    let server = start(&db, &[]);
    let mut owner = server.connect("OWNER");
    let mut x = server.connect("X");
    let id = id_of(&server, "X");
    let refused = x.query(&format!("END CONNECTION {id}")).unwrap_err();
    assert_eq!(state(&refused).1, -104, "not the owner");
    let none = owner.query("END CONNECTION 999").unwrap_err();
    assert_eq!(state(&none), ("08003", -919));
    assert!(!owner.is_lost(), "of another connection: the owner's goes on");
    owner.query("VALUES 1").unwrap();
    assert!(owner.in_transaction());
    let mut long = server.raw();
    long.hello("Y");
    long.send(&Request::Query {
        sql: "SELECT COUNT(*) FROM X.T A, X.T B, X.T C, X.T D".into(),
        ends: false,
        attributes: Vec::new(),
        multi: false,
    });
    let y = id_of(&server, "Y");
    long.0.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
    // Canceled once it runs, as a cancel before is of nothing.
    let cancelled = loop {
        owner.query(&format!("CANCEL CONNECTION {y}")).unwrap();
        match long.receive() {
            None | Some(Reply::Description(_)) => {}
            Some(reply) => break reply,
        }
    };
    let Reply::Error(failure) = cancelled else { panic!("{cancelled:?}") };
    assert_eq!(state(&failure), ("TB920", -920));
    long.0.set_read_timeout(None).unwrap();
    long.send(&Request::Query { sql: "VALUES 1".into(), ends: false, attributes: Vec::new(), multi: false });
    assert!(matches!(long.receive(), Some(Reply::Description(_))), "its session goes on");
    x.query("INSERT INTO T VALUES (100)").unwrap();
    owner.query(&format!("END CONNECTION {id}")).unwrap();
    assert!(owner.in_transaction(), "the owner's transaction goes on");
    let ended = x.query("VALUES 1").unwrap_err();
    assert_eq!(state(&ended), ("08006", -919));
    assert_eq!(count(&db, "X", "T"), "100", "rolled back");
    owner.query("COMMIT").unwrap();
    let own = id_of(&server, "OWNER");
    // Its own is ended as its statement ends, its reply let go or not.
    drop(owner.query(&format!("END CONNECTION {own}")));
    assert_eq!(state(&owner.query("VALUES 1").unwrap_err()).0, "08006", "a session ends its own so too");
}

/// Verifies: [DESIGN] RULES.md D43. A user's sessions end once the user is
/// dropped. Its next statement is refused (SQLSTATE 28000) and its
/// connection closed, its transaction rolled back. A new password ends
/// none. Nor does dropping a user end the session of another identifier,
/// a user or not.
#[test]
fn a_dropped_users_sessions_end() {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.create_user("BOB", b"y").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION BOB CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[]);
    let (mut ann, mut bob, mut x) = (server.connect("ann"), server.connect("bob"), server.connect("X"));
    bob.query("INSERT INTO T VALUES (1)").unwrap();
    db.set_verifier("BOB", b"z").unwrap();
    assert_eq!(rows(&bob.query("SELECT COUNT(*) FROM T").unwrap()), ["1"], "a new password ends none");
    ann.query("DROP USER bob").unwrap();
    let dropped = bob.query("VALUES 1").unwrap_err();
    assert_eq!(state(&dropped), ("28000", -919));
    assert!(dropped.message.contains("the user BOB was dropped"), "{}", dropped.message);
    assert!(bob.is_lost());
    assert_eq!(count(&db, "BOB", "T"), "0", "rolled back");
    assert_eq!(rows(&ann.query("VALUES 1").unwrap()), ["1"], "a user still");
    assert_eq!(rows(&x.query("VALUES 1").unwrap()), ["1"], "not a user");
}

/// Verifies: [DESIGN] RULES.md D43, D3720. Frame by frame, a session
/// whose user was dropped has its next request answered by an Error of
/// SQLSTATE 28000 and SQLCODE -919, the connection's, and the server then
/// closes the connection, as the protocol's Error says.
#[test]
fn a_dropped_users_next_request_is_refused_and_closed() {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.create_user("BOB", b"y").unwrap();
    let server = start(&db, &[]);
    let mut ann = server.connect("ann");
    let mut bob = server.raw();
    bob.hello("bob");
    bob.send(&Request::Query { sql: "VALUES 1".into(), ends: false, attributes: Vec::new(), multi: false });
    // A user still, its statement answered up to its Complete.
    loop {
        match bob.receive().unwrap() {
            Reply::Complete(completed) => break assert_eq!(completed.sqlcode, 0),
            Reply::Error(failure) => panic!("{failure}"),
            _ => {}
        }
    }
    ann.query("DROP USER bob").unwrap();
    bob.send(&Request::Query { sql: "VALUES 1".into(), ends: false, attributes: Vec::new(), multi: false });
    let refused = bob.refusal();
    assert_eq!(state(&refused), ("28000", -919));
    assert!(refused.ends_connection(), "{refused}");
    assert!(refused.message.contains("the user BOB was dropped"), "{}", refused.message);
}

/// The address of a server of one connection on loopback, as a compute
/// node serves: Hello is answered by Ready, the first statement by
/// `first` and the second by its Complete, and then it closes.
fn answering(first: Reply) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let ready = Reply::Ready { authorization: "X".into(), key: CancelKey([0; 16]), capabilities: Vec::new(), server: "turborel".into() };
    let second = Reply::Complete(Completed { sqlcode: 0, sqlstate: "00000".into(), ..Completed::default() });
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        for reply in [ready, first, second] {
            let mut head = [0_u8; HEADER];
            stream.read_exact(&mut head).unwrap();
            let (_, length) = header(head, u32::MAX).unwrap();
            stream.read_exact(&mut vec![0_u8; length]).unwrap();
            let mut bytes = Vec::new();
            reply.encode(&mut bytes);
            stream.write_all(&bytes).unwrap();
        }
    });
    address
}

/// Verifies: [EXTENSION] RULES.md D3720, D3590. A statement a compute node
/// answers with the server's refusal of a range a certificate does not
/// bind, SQLSTATE 28T02, fails alone. The client keeps the connection, and
/// the next statement on it gets its own reply. Regression test
/// (R-TEST-7). The refusal carried SQLCODE -919, which the client takes as
/// the connection's, so it dropped a connection the server went on
/// serving.
#[test]
fn a_statement_refused_a_range_not_bound_keeps_its_connection() {
    let refused = Failure::from(&unbound("range 2: the certificate of the node asking binds it to other ranges than range 2"));
    let mut c = connection::connect(answering(Reply::Error(refused.plain())), "X", &mut Trust).unwrap();
    let failure = c.query("COMMIT").unwrap_err();
    assert_eq!(state(&failure), ("28T02", -104));
    assert!(!failure.ends_connection(), "{failure}");
    assert!(!c.is_lost(), "the connection is kept");
    assert_eq!(done(&c.query("VALUES 1").unwrap()), 0, "the next statement's own reply");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §20.1 GR2a]; [DESIGN] RULES.md
/// D36, D42. A client that sends nothing for
/// SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS while its transaction is active
/// is told so (SQLSTATE 08006) and closed, its transaction rolled back and
/// its locks let go. One outside a transaction waits as long as it likes.
#[test]
fn a_connection_idle_in_a_transaction_is_closed() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[(IDLE_IN_TRANSACTION_TIMEOUT_MS, 100)]);
    let mut raw = server.raw();
    raw.hello("X");
    std::thread::sleep(Duration::from_millis(300));
    raw.send(&Request::Query { sql: "INSERT INTO T VALUES (1)".into(), ends: false, attributes: Vec::new(), multi: false });
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { sqlcode: 0, active: true, .. }))), "outside one, it waited");
    let refused = raw.refusal();
    assert_eq!(state(&refused), ("08006", -919));
    assert!(refused.message.contains("SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS"), "{}", refused.message);
    let holder = db.session("X");
    holder.run("DELETE FROM T").unwrap();
    holder.rollback().unwrap();
    assert_eq!(count(&db, "X", "T"), "0", "rolled back, its locks let go");
}

/// Rows of X.T, so a join of four of it runs longer than any test.
const MANY: usize = 1000;

/// The most a session waits for the lock of a statement whose client is
/// gone, far longer than finding it gone takes, so the wait is bounded
/// only for a server that never finds it.
const LOCK_WAIT_MS: u32 = 60_000;

/// Verifies: [ISO/IEC 9075:1992 §20.1 GR2a]; [DESIGN] RULES.md D335, D44. A
/// statement whose client closes its connection while it runs is
/// canceled, the connection's session rolled back and its locks let go.
/// A statement that would run far longer than any test stops, and another
/// session's UPDATE of the row the gone session updated waits no more,
/// that update undone.
#[test]
fn a_statement_stops_once_its_client_is_gone() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER) CREATE TABLE R (K INTEGER)").unwrap();
    let filling = db.session("X");
    let values: Vec<String> = (0..MANY).map(|k| format!("({k})")).collect();
    filling.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    filling.run("INSERT INTO R VALUES (1)").unwrap();
    filling.commit().unwrap();
    let server = start(&db, &[]);
    let mut gone = server.raw();
    gone.hello("X");
    gone.send(&Request::Query { sql: "UPDATE R SET K = 2".into(), ends: false, attributes: Vec::new(), multi: false });
    assert!(matches!(gone.receive(), Some(Reply::Complete(Completed { sqlcode: 0, active: true, .. }))));
    let long = "SELECT COUNT(*) FROM T A, T B, T C, T D";
    gone.send(&Request::Query { sql: long.into(), ends: false, attributes: Vec::new(), multi: false });
    let owner = db.session("OWNER");
    let state = "SELECT STATE FROM INFORMATION_SCHEMA.CONNECTIONS WHERE USER_NAME = 'X'";
    while rows_of(&owner, state) != ["RUNNING"] {
        std::thread::yield_now();
    }
    drop(gone);
    let waiting = db.session("X");
    waiting.run(&format!("SET LOCKS.TIMEOUT_MS = {LOCK_WAIT_MS}")).unwrap();
    waiting.run("UPDATE R SET K = K + 10").unwrap();
    waiting.commit().unwrap();
    assert_eq!(rows_of(&waiting, "SELECT K FROM R"), ["11"], "the gone session's update undone");
    while !rows_of(&owner, state).is_empty() {
        std::thread::yield_now();
    }
}

/// The rows of `query` in `session`, its transaction then rolled back.
fn rows_of(session: &turborel::db::Session, query: &str) -> Vec<String> {
    let mut cursor = session.open_cursor(query).unwrap();
    let mut all = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        all.push(row.iter().map(|v| v.to_string().trim_end().to_owned()).collect::<Vec<_>>().join(","));
    }
    drop(cursor);
    session.rollback().unwrap();
    all
}
