//! The protocol over a connection (RULES.md D45). The tests cover prepared
//! statements and their cursors, read a batch at a time [ISO/IEC 9075:1992
//! §17], and requests sent before the last is answered. They cover a
//! running statement canceled from another connection too.

use turborel::db::Database;
use turborel::value::{Decimal, Value};
use turborel_client::connection::Outcome;
use turborel_protocol::{Completed, Reply, Request};
use turborel_server::settings::{BATCH_BYTES, MAX_STATEMENTS};

use crate::common::{done, rows, start, state};

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// A database whose table X.T holds K from 1 to `n`.
fn database(n: i128) -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL)").unwrap();
    let s = db.session("X");
    for k in 1..=n {
        s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
    }
    s.commit().unwrap();
    db
}

fn keys(batch: &[Vec<Value>]) -> Vec<String> {
    batch.iter().map(|r| r[0].to_string()).collect()
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR7a, SR5a, §20.10] a CALL
/// prepared over a connection takes `?` as the argument of an OUT or
/// INOUT parameter. Prepared describes its input parameters, an INOUT
/// one's among them, and a column for each output. Executed, its outputs'
/// values come as a row of those columns before its completion, null of
/// a row not found. A CALL of none completes as another statement does.
#[test]
fn a_prepared_call_sends_its_outputs_as_a_row() {
    let db = database(3);
    let x = db.session("X");
    x.run("CREATE PROCEDURE FIND (IN WANTED INTEGER, OUT GOT INTEGER) READS SQL DATA SELECT K * 10 INTO GOT FROM T WHERE K = WANTED")
        .unwrap();
    x.run("CREATE PROCEDURE BUMP (INOUT N INTEGER, OUT SEEN VARCHAR(5)) READS SQL DATA SELECT N + MAX(K), 'X' INTO N, SEEN FROM T")
        .unwrap();
    x.run("CREATE PROCEDURE ADD_ROW (IN K INTEGER) MODIFIES SQL DATA INSERT INTO T VALUES (K)").unwrap();
    x.commit().unwrap();
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let find = c.prepare("CALL FIND(?, ?)").unwrap();
    assert_eq!(find.inputs().len(), 1);
    assert_eq!(find.columns().iter().map(|c| c.name.clone().unwrap_or_default()).collect::<Vec<_>>(), ["GOT"]);
    let Outcome::Rows { columns, rows: got } = c.execute(&find, &[int(2)]).unwrap() else { panic!("rows") };
    assert_eq!((columns.len(), keys(&got)), (1, vec!["20".to_owned()]));
    let Outcome::Rows { rows: none, .. } = c.execute(&find, &[int(9)]).unwrap() else { panic!("rows") };
    assert_eq!(keys(&none), ["NULL"]);
    let bump = c.prepare("CALL BUMP(?, ?)").unwrap();
    assert_eq!(bump.inputs().len(), 1);
    let Outcome::Rows { rows: bumped, .. } = c.execute(&bump, &[int(4)]).unwrap() else { panic!("rows") };
    assert_eq!(bumped[0].iter().map(ToString::to_string).collect::<Vec<_>>(), ["7", "X"]);
    let add = c.prepare("CALL ADD_ROW(?)").unwrap();
    assert_eq!(add.columns().len(), 0);
    assert!(matches!(c.execute(&add, &[int(4)]).unwrap(), Outcome::Done(_)));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6, §17.8, §17.10, §17.14,
/// §17.15, §17.16, §17.7]; [DESIGN] RULES.md D45. A statement prepared over
/// a connection is described, its parameters' types and its columns. A
/// query's cursor opened with values sends the rows asked for and says it
/// has more, which fetch sends, until it has none and is closed. Closed,
/// it is opened again. Another statement executes with its values.
#[test]
fn prepared_statements_read_a_batch_at_a_time() {
    let db = database(5);
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let query = c.prepare("SELECT K FROM T WHERE K > ? ORDER BY K").unwrap();
    assert_eq!(query.inputs().len(), 1);
    assert_eq!(query.columns()[0].name.as_deref(), Some("K"));
    let first = c.open_cursor(&query, &[int(0)], 2).unwrap();
    assert_eq!((keys(&first.rows), first.more), (vec!["1".to_owned(), "2".to_owned()], true));
    let next = c.fetch(&query, 2).unwrap();
    assert_eq!((keys(&next.rows), next.more), (vec!["3".to_owned(), "4".to_owned()], true));
    let rest = c.fetch(&query, 0).unwrap();
    assert_eq!((keys(&rest.rows), rest.more), (vec!["5".to_owned()], false), "all sent: closed");
    let again = c.open_cursor(&query, &[int(3)], 1).unwrap();
    assert_eq!((keys(&again.rows), again.more), (vec!["4".to_owned()], true));
    c.close(&query).unwrap();
    let Outcome::Rows { rows: all, .. } = c.execute(&query, &[int(4)]).unwrap() else { panic!("rows") };
    assert_eq!(keys(&all), ["5"]);
    let insert = c.prepare("INSERT INTO T VALUES (?)").unwrap();
    assert_eq!(insert.columns().len(), 0);
    assert!(matches!(c.execute(&insert, &[int(6)]).unwrap(), Outcome::Done(Completed { sqlcode: 0, .. })));
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["6"]);
    c.deallocate(insert).unwrap();
    c.deallocate(query).unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §13.2 GR1, §13.3 GR1, §13.4
/// GR1, §17.7 GR1, GR2, §17.9 GR5a, §17.10 GR1]. Over a connection, a
/// cursor opened while open, or fetched or closed while not, is an invalid
/// cursor state (SQLSTATE 24000). So is a statement destroyed while its
/// cursor is open. One not prepared is an invalid statement name (26000).
/// Values not one for each parameter give 07001. The connection goes on.
#[test]
fn prepared_statements_are_refused_saying_why() {
    let db = database(3);
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let query = c.prepare("SELECT K FROM T WHERE K > ?").unwrap();
    assert_eq!(state(&c.fetch(&query, 1).unwrap_err()).0, "24000", "not open");
    assert_eq!(state(&c.close(&query).unwrap_err()).0, "24000", "not open");
    assert_eq!(state(&c.open_cursor(&query, &[], 1).unwrap_err()).0, "07001");
    assert!(c.open_cursor(&query, &[int(0)], 1).unwrap().more);
    assert_eq!(state(&c.open_cursor(&query, &[int(0)], 1).unwrap_err()).0, "24000", "open");
    let mut raw = server.raw();
    raw.hello("X");
    raw.send(&Request::Execute { statement: 9, values: vec![], rows: 0, ends: false, cursor: 0, attributes: Vec::new(), scroll: false });
    let Some(Reply::Error(unknown)) = raw.receive() else { panic!("no error") };
    assert_eq!(state(&unknown), ("26000", -921));
    raw.send(&Request::Deallocate { statement: 9 });
    {
        let Some(Reply::Error(f)) = raw.receive() else { panic!("not the value expected") };
        assert_eq!(f.sqlstate, "26000");
    }
    raw.send(&Request::Prepare { statement: 1, sql: "SELECT K FROM T".into() });
    assert!(matches!(raw.receive(), Some(Reply::Prepared { statement: 1, .. })));
    raw.send(&Request::Execute { statement: 1, values: vec![], rows: 1, ends: false, cursor: 0, attributes: Vec::new(), scroll: false });
    assert!(matches!(raw.receive(), Some(Reply::Rows(_))), "no Description: Prepared gave the columns");
    assert!(matches!(raw.receive(), Some(Reply::Suspended)));
    raw.send(&Request::Deallocate { statement: 1 });
    {
        let Some(Reply::Error(f)) = raw.receive() else { panic!("open") };
        assert_eq!(f.sqlstate, "24000", "open");
    }
    raw.send(&Request::Prepare { statement: 1, sql: "SELECT 1 FROM T".into() });
    {
        let Some(Reply::Error(f)) = raw.receive() else { panic!("prepared again, its cursor open [§17.6 GR6]") };
        assert_eq!(f.sqlstate, "24000", "prepared again, its cursor open [§17.6 GR6]");
    }
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["3"], "the connection goes on");
}

/// Verifies: [DESIGN] RULES.md D45. Requests sent together are each
/// answered in order, what one of them fails leaving the rest to run. A
/// result of more than a batch among them comes whole, and in its place.
/// A statement whose request ends its transaction is committed in its
/// turn, and it holds. A Terminate sent with them is taken after them.
#[test]
fn requests_sent_together_are_each_answered_in_their_turn() {
    let db = database(40);
    let server = start(&db, &[(BATCH_BYTES, 1)]);
    let mut raw = server.raw();
    raw.hello("X");
    let mut bytes = Vec::new();
    Request::Query { sql: "SELECT K FROM T".into(), ends: false, attributes: Vec::new(), multi: false }.encode(&mut bytes);
    Request::Query { sql: "SELECT NOTHING FROM T".into(), ends: false, attributes: Vec::new(), multi: false }.encode(&mut bytes);
    for _ in 0..40 {
        Request::Query { sql: "SELECT COUNT(*) FROM T".into(), ends: false, attributes: Vec::new(), multi: false }.encode(&mut bytes);
    }
    Request::Query { sql: "INSERT INTO T VALUES (41)".into(), ends: true, attributes: Vec::new(), multi: false }.encode(&mut bytes);
    Request::Terminate.encode(&mut bytes);
    raw.send_bytes(&bytes);
    assert!(matches!(raw.receive(), Some(Reply::Description(_))));
    let mut read = 0;
    let completed = loop {
        match raw.receive() {
            Some(Reply::Rows(batch)) => read += batch.len(),
            other => break other,
        }
    };
    assert_eq!(read, 40, "all of it, a batch at a time");
    assert!(matches!(completed, Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    assert!(matches!(raw.receive(), Some(Reply::Error(_))), "the failure, in its turn");
    for _ in 0..40 {
        assert!(matches!(raw.receive(), Some(Reply::Description(_))));
        {
            let Some(Reply::Rows(r)) = raw.receive() else { panic!("not the value expected") };
            assert_eq!(r[0][0].to_string(), "40");
        }
        assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    }
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { sqlcode: 0, active: false, .. }))), "committed with it");
    assert!(raw.receive().is_none(), "closed");
    let mut c = server.connect("X");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["41"]);
}

/// Verifies: [DESIGN] RULES.md D45. Requests sent before the last is
/// answered are each answered, in order. A connection holds at most
/// SERVER.MAX_STATEMENTS prepared statements, one prepared again taking
/// its own place.
#[test]
fn requests_are_answered_in_order() {
    let db = database(2);
    let server = start(&db, &[(MAX_STATEMENTS, 1)]);
    let mut raw = server.raw();
    raw.hello("X");
    let batch = [
        Request::Prepare { statement: 7, sql: "SELECT K FROM T WHERE K = ?".into() },
        Request::Execute { statement: 7, values: vec![int(2)], rows: 0, ends: false, cursor: 0, attributes: Vec::new(), scroll: false },
        Request::Query { sql: "SELECT COUNT(*) FROM T".into(), ends: false, attributes: Vec::new(), multi: false },
        Request::Prepare { statement: 8, sql: "SELECT K FROM T".into() },
        Request::Prepare { statement: 7, sql: "SELECT K FROM T".into() },
    ];
    let mut bytes = Vec::new();
    for request in &batch {
        request.encode(&mut bytes);
    }
    raw.send_bytes(&bytes);
    assert!(matches!(raw.receive(), Some(Reply::Prepared { statement: 7, .. })));
    {
        let Some(Reply::Rows(r)) = raw.receive() else { panic!("not the value expected") };
        assert!(r.len() == 1 && r[0][0].to_string() == "2");
    }
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    assert!(matches!(raw.receive(), Some(Reply::Description(_))));
    assert!(matches!(raw.receive(), Some(Reply::Rows(_))));
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    {
        let Some(Reply::Error(f)) = raw.receive() else { panic!("past the limit") };
        assert_eq!(f.sqlcode, -918, "past the limit");
    }
    assert!(matches!(raw.receive(), Some(Reply::Prepared { statement: 7, .. })), "its own place");
}

/// Verifies: [EXTENSION] [DESIGN] RULES.md D45. A Query or an Execute that
/// ends the transaction with its statement is committed once the
/// statement succeeds, its completion saying no transaction is active,
/// and another connection sees its change. It is rolled back if the
/// statement fails, a change before it undone. The client's autocommit
/// sends each statement so, and a cursor it opens keeps its transaction
/// until it is closed (RULES.md D199).
#[test]
fn a_request_may_end_its_transaction_with_its_statement() {
    let db = database(3);
    let server = start(&db, &[]);
    let mut raw = server.raw();
    raw.hello("X");
    raw.send(&Request::Query { sql: "INSERT INTO T VALUES (4)".into(), ends: true, attributes: Vec::new(), multi: false });
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { sqlcode: 0, active: false, .. }))));
    let mut c = server.connect("X");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["4"], "committed");
    raw.send(&Request::Query { sql: "INSERT INTO T VALUES (5)".into(), ends: false, attributes: Vec::new(), multi: false });
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { active: true, .. }))));
    raw.send(&Request::Query { sql: "INSERT INTO T VALUES ('x')".into(), ends: true, attributes: Vec::new(), multi: false });
    {
        let Some(Reply::Error(f)) = raw.receive() else { panic!("not the value expected") };
        assert!(!f.active);
    }
    raw.send(&Request::Prepare { statement: 1, sql: "SELECT COUNT(*) FROM T".into() });
    assert!(matches!(raw.receive(), Some(Reply::Prepared { .. })));
    raw.send(&Request::Execute { statement: 1, values: vec![], rows: 0, ends: true, cursor: 0, attributes: Vec::new(), scroll: false });
    {
        let Some(Reply::Rows(r)) = raw.receive() else { panic!("rolled back") };
        assert_eq!(r[0][0].to_string(), "4", "rolled back");
    }
    assert!(matches!(raw.receive(), Some(Reply::Complete(Completed { active: false, .. }))));
    c.set_autocommit(true);
    assert!(c.autocommit());
    let insert = c.prepare("INSERT INTO T VALUES (?)").unwrap();
    c.execute(&insert, &[int(6)]).unwrap();
    assert!(!c.in_transaction(), "committed with the statement");
    let mut other = server.connect("X");
    assert_eq!(rows(&other.query("SELECT COUNT(*) FROM T").unwrap()), ["5"], "seen by another connection");
    let query = c.prepare("SELECT K FROM T ORDER BY K").unwrap();
    let first = c.open_cursor(&query, &[], 1).unwrap();
    assert!(first.more && c.in_transaction(), "a cursor keeps its transaction");
    c.close(&query).unwrap();
    assert!(!c.in_transaction(), "granted fetch-ends, closed, it ends it");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["5"]);
    assert!(!c.in_transaction(), "a query ends it");
    assert!(c.query("INSERT INTO T VALUES ('x')").is_err());
    assert!(!c.in_transaction(), "a failure ends it too");
}

/// Verifies: [DESIGN] RULES.md D44, D45. A statement a connection runs is
/// canceled from another thread, over a new connection with the key its
/// Ready gave. It fails (SQLCODE -920) and the session goes on. A cancel
/// with a key of no connection does nothing.
#[test]
fn a_running_statement_is_cancelled_over_another_connection() {
    let db = database(300);
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let canceller = c.canceller().unwrap();
    let mut raw = server.raw();
    raw.send(&Request::Cancel(turborel_protocol::CancelKey([1; 16])));
    assert!(raw.receive().is_none(), "closed, nothing said");
    let running = std::thread::spawn(move || {
        let outcome = c.query("SELECT COUNT(*) FROM T A, T B, T C");
        (c, outcome.map(|o| done_or_rows(&o)))
    });
    // Canceled once it runs, as a cancel before is of nothing.
    while !running.is_finished() {
        canceller.cancel().unwrap();
        std::thread::yield_now();
    }
    let (mut c, outcome) = running.join().unwrap();
    let failure = outcome.unwrap_err();
    assert_eq!(state(&failure), ("TB920", -920));
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["300"], "the session goes on");
    assert_eq!(done(&c.query("COMMIT").unwrap()), 0);
}

fn done_or_rows(outcome: &Outcome) -> usize {
    match outcome {
        Outcome::Rows { rows, .. } => rows.len(),
        Outcome::Done(_) => 0,
    }
}

/// Runs a long statement over `c` on a thread, cancelling it with
/// `canceller` until it ends. It gives `c` back and the statement's
/// SQLCODE, 0 if it succeeded.
fn cancelled<S: std::io::Read + std::io::Write + Send + 'static>(
    mut c: turborel_client::connection::Connection<S>,
    canceller: &turborel_client::Canceller,
) -> (turborel_client::connection::Connection<S>, i32) {
    let running = std::thread::spawn(move || {
        let outcome = c.query("SELECT COUNT(*) FROM T A, T B, T C");
        (c, outcome.err().map_or(0, |f| f.sqlcode))
    });
    while !running.is_finished() {
        canceller.cancel().unwrap();
        std::thread::yield_now();
    }
    running.join().unwrap()
}

/// Verifies: [DESIGN] RULES.md D44, D45. A statement is canceled over the
/// way its connection was made. It goes over TLS, with the same trust in
/// the server, and over its Unix socket or, on Windows, named pipe. A
/// connection over a stream given to it cannot reach its server again, so
/// has no canceller. A canceller never shows its key, and fails to cancel
/// once the server is gone.
#[test]
fn a_statement_is_cancelled_over_tls_and_a_socket() {
    let pki = crate::common::pki("cancel-tls");
    let db = database(300);
    crate::common::secured(&db, &pki, "ON");
    #[cfg(any(unix, windows))]
    let socket = pki.scratch.socket("s");
    #[cfg(any(unix, windows))]
    db.set_setting(turborel_server::settings::SOCKET, &Value::Char(socket.display().to_string().into())).unwrap();
    let server = start(&db, &[]);
    let secure = crate::common::over_tls(&server, &pki, "localhost").unwrap();
    let canceller = secure.canceller().unwrap();
    assert_eq!(format!("{canceller:?}"), "Canceller(..)");
    let (_, code) = cancelled(secure, &canceller);
    assert_eq!(code, -920, "over TLS");
    #[cfg(any(unix, windows))]
    {
        let local = turborel_client::connection::connect_local(&socket, "X", &mut turborel_client::connection::Trust).unwrap();
        let local_canceller = local.canceller().unwrap();
        let (_, code) = cancelled(local, &local_canceller);
        assert_eq!(code, -920, "over the socket");
    }
    let stream = std::net::TcpStream::connect(server.address).unwrap();
    let given = turborel_client::connection::Connection::open(stream, "X", &mut turborel_client::connection::Trust).unwrap();
    assert!(given.canceller().is_none());
    drop(server);
    assert_eq!(canceller.cancel().map_err(|f| state(&f).0.to_owned()).err().as_deref(), Some("08006"), "the server is gone");
}

/// Verifies: [EXTENSION] RULES.md D53, D45. A value of a type beyond the
/// standard reaches a client without its plug-in as the type's name, its
/// text and its kind's bytes, shown as its text, and its column's type as
/// one beyond the standard. Sent back as a statement's value, the server
/// reads it as its type again.
#[test]
fn plug_in_values_cross_the_wire() {
    use turborel::value::SqlType;
    use turborel::value::types::{UNREGISTERED, parts};
    use turborel_test_support::types::{IDENT_BYTES, Ident};
    let db = Database::new();
    db.register_type(Box::new(Ident)).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K IDENT, N INTEGER)").unwrap();
    let hex = format!("{:032X}", 1);
    let s = db.session("X");
    s.run(&format!("INSERT INTO T VALUES (CAST('{hex}' AS IDENT), 7)")).unwrap();
    s.commit().unwrap();
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let query = c.prepare("SELECT K FROM T").unwrap();
    assert_eq!(query.columns()[0].data_type.kind().name(), UNREGISTERED.name(), "not registered here");
    let Outcome::Rows { rows: got, .. } = c.execute(&query, &[]).unwrap() else { panic!("rows") };
    let k = got[0][0].clone();
    assert_eq!(k.to_string(), hex, "shown as its text");
    let (name, text, bytes) = parts(&k).unwrap();
    assert_eq!((name.as_str(), text.as_str(), bytes.len()), ("IDENT", hex.as_str(), IDENT_BYTES.saturating_add(4)));
    let by_key = c.prepare("SELECT N FROM T WHERE K = CAST(? AS CHARACTER(32))").err();
    assert!(by_key.is_some(), "an IDENT and a string do not compare");
    let back = c.prepare("SELECT N FROM T WHERE K = (SELECT K FROM T WHERE N = ?)").unwrap();
    let Outcome::Rows { rows: n, .. } = c.execute(&back, &[Value::Exact(Decimal::new(7, 0))]).unwrap() else { panic!("rows") };
    assert_eq!(keys(&n), ["7"]);
    let insert = c.prepare("INSERT INTO T (K) VALUES (?)").unwrap();
    assert!(matches!(c.execute(&insert, &[k]).unwrap(), Outcome::Done(_)), "sent back, read as an IDENT");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T WHERE N IS NULL").unwrap()), ["1"]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §7.6] RULES.md D174. Over a connection
/// a query of a delta table sends rows, directly and prepared, the
/// statement run at each opening.
#[test]
fn rows_of_a_data_change_statement_are_sent() {
    let db = database(2);
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let Outcome::Rows { rows: inserted, .. } = c.query("SELECT K FROM NEW TABLE (INSERT INTO T VALUES (7))").unwrap() else {
        panic!("rows")
    };
    assert_eq!(keys(&inserted), ["7"]);
    let Outcome::Rows { rows: gone, .. } = c.query("SELECT K FROM OLD TABLE (DELETE FROM T WHERE K = 1)").unwrap() else { panic!("rows") };
    assert_eq!(keys(&gone), ["1"]);
    let update = c.prepare("SELECT K FROM FINAL TABLE (UPDATE T SET K = K + ? WHERE K = 2)").unwrap();
    assert_eq!((update.inputs().len(), update.columns()[0].name.as_deref()), (1, Some("K")));
    let Outcome::Rows { rows: updated, .. } = c.execute(&update, &[int(10)]).unwrap() else { panic!("rows") };
    assert_eq!(keys(&updated), ["12"]);
    let Outcome::Rows { rows: left, .. } = c.query("SELECT K FROM T ORDER BY K").unwrap() else { panic!("rows") };
    assert_eq!(keys(&left), ["7", "12"]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.11 GR6c ii 2 B, §20.7 GR5a xix 1 A,
/// xxi, xxvi, §6.13 GR12d ii, §9.2 GR3b v] RULES.md D391, D3360. Over a
/// connection, a `?`'s value longer than its INSERT's or UPDATE's column is
/// cast to the column's type, cut, and the statement completes with the
/// warning 01004, executed again from its kept plan too. A literal of the
/// same length is assigned, not cast, and is refused with 22001. A `?`
/// compared with the column takes CHARACTER VARYING of the longest length,
/// so a longer value is compared whole, finds no row and warns of nothing.
/// A value that fits raises no warning. Regression test (R-TEST-7). The
/// compared value was cut and found the rows it began.
#[test]
fn a_parameter_cut_to_its_type_warns() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE V (K INTEGER, S VARCHAR(5))").unwrap();
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    let text = |s: &str| Value::Char(s.into());
    let insert = c.prepare("INSERT INTO V VALUES (?, ?)").unwrap();
    for k in 1..=2 {
        done(&c.execute(&insert, &[int(k), text("abcdefgh")]).unwrap());
        assert_eq!(c.warning(), Some("01004"), "insert {k}");
    }
    done(&c.execute(&insert, &[int(3), text("abc")]).unwrap());
    assert_eq!(c.warning(), None, "it fits");
    assert_eq!(state(&c.query("INSERT INTO V VALUES (4, 'abcdefgh')").unwrap_err()).0, "22001");
    let update = c.prepare("UPDATE V SET S = ? WHERE K = 3").unwrap();
    done(&c.execute(&update, &[text("uvwxyz")]).unwrap());
    assert_eq!(c.warning(), Some("01004"), "update");
    let compared = c.prepare("SELECT K FROM V WHERE S = ? ORDER BY K").unwrap();
    assert_eq!(compared.inputs()[0].clone().data_type(), turborel::value::DataType::varying(turborel::value::MAX_CHARACTER_LENGTH));
    for _ in 0..2 {
        assert_eq!(rows(&c.execute(&compared, &[text("abcdefgh")]).unwrap()), Vec::<String>::new());
        assert_eq!(c.warning(), None, "compared whole");
    }
    assert_eq!(rows(&c.execute(&compared, &[text("abcde")]).unwrap()), ["1", "2"]);
    assert_eq!(rows(&c.query("SELECT S FROM V ORDER BY K").unwrap()), ["abcde", "abcde", "uvwxy"]);
    c.terminate().unwrap();
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR5a xxi, §20.11 GR6c ii 2 B]
/// RULES.md D3360, D3362. Over a connection, the statements that compare
/// a `?` with '', with the values 'b' sent as character strings, give the
/// rows their filters select: none of `? = ''`, row 2 of `? = '' OR ORGANIZATION = ?`, and
/// every row of '' given. Regression test (R-TEST-7). The first two gave
/// every row.
#[test]
fn a_parameter_compared_with_an_empty_string_keeps_its_value_over_a_connection() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (ORGANIZATION VARCHAR(20), N INTEGER)").unwrap();
    let s = db.session("ANN");
    s.run("INSERT INTO T VALUES ('a',1),('b',2),('c',3)").unwrap();
    s.commit().unwrap();
    let server = start(&db, &[]);
    let mut c = server.connect("ANN");
    let b = || Value::Char("b".into());
    let alone = c.prepare("SELECT N FROM T WHERE ? = '' ORDER BY N").unwrap();
    let either = c.prepare("SELECT N FROM T WHERE ? = '' OR ORGANIZATION = ? ORDER BY N").unwrap();
    for _ in 0..2 {
        assert_eq!(rows(&c.execute(&alone, &[b()]).unwrap()), Vec::<String>::new());
        assert_eq!(rows(&c.execute(&either, &[b(), b()]).unwrap()), ["2"]);
        assert_eq!(rows(&c.execute(&either, &[Value::Char("".into()), b()]).unwrap()), ["1", "2", "3"]);
    }
    c.terminate().unwrap();
}
