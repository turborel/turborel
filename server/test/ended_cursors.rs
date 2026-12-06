//! A connection's cursors as their transaction ends, spoken frame by frame
//! (RULES.md D3680) [X3.135-1986 §8.9 GR2]. A scrollable cursor and one
//! read forward, each left with rows to come, are closed by COMMIT, by
//! ROLLBACK and by a request that ends its transaction. A Fetch then fails
//! as of a cursor closed with its transaction, an Execute opens the cursor
//! anew with no Close, and a Close fails as of a cursor not open.

use turborel::db::{Database, Orientation};
use turborel_protocol::{Reply, Request};
use turborel_test_support::server::Raw;

use crate::common::start;

/// A database whose table X.T holds K from 1 to 3.
fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL)").unwrap();
    let s = db.session("X");
    s.run("INSERT INTO T VALUES (1), (2), (3)").unwrap();
    s.commit().unwrap();
    db
}

/// The keys the replies up to the next Suspended, Complete or Error hold,
/// and that last reply.
fn answer(raw: &mut Raw) -> (Vec<String>, Reply) {
    let mut keys = Vec::new();
    loop {
        match raw.receive().expect("the connection kept") {
            Reply::Rows(rows) => keys.extend(rows.iter().map(|row| row[0].to_string())),
            Reply::Description(_) => {}
            last => return (keys, last),
        }
    }
}

/// The SQLSTATE and the message of `reply`, an Error.
fn refused(reply: &Reply) -> (String, String) {
    let Reply::Error(failure) = reply else { panic!("refused: {reply:?}") };
    (failure.sqlstate.clone(), failure.message.clone())
}

/// The keys of the next row of statement 1's cursor.
fn fetched(raw: &mut Raw) -> Vec<String> {
    raw.send(&Request::Fetch { statement: 1, cursor: 0, rows: 1, orientation: Orientation::Next });
    answer(raw).0
}

/// Whether a Fetch of statement 1's cursor fails as of one not open.
fn not_open(raw: &mut Raw) -> bool {
    raw.send(&Request::Fetch { statement: 1, cursor: 0, rows: 1, orientation: Orientation::Next });
    let (state, message) = refused(&answer(raw).1);
    state == "24000" && message.contains("not open")
}

/// Opens the cursor of statement 1, scrollable if `scroll`, its first row
/// sent and the rest to come.
fn opened(raw: &mut Raw, scroll: bool) {
    raw.send(&Request::Execute { statement: 1, cursor: 0, values: Vec::new(), rows: 1, ends: false, attributes: Vec::new(), scroll });
    let (keys, last) = answer(raw);
    assert_eq!(keys, ["1"], "opened anew, from its first row");
    assert!(matches!(last, Reply::Suspended), "{last:?}");
}

/// Ends the transaction as `end` says, a statement, or a request that ends
/// it if `ends`.
fn ended(raw: &mut Raw, (end, ends): (&str, bool)) {
    raw.send(&Request::Query { sql: end.into(), ends, attributes: Vec::new(), multi: false });
    let (_, last) = answer(raw);
    assert!(matches!(last, Reply::Complete(ref c) if !c.active), "{end}: {last:?}");
}

/// Verifies: [X3.135-1986 §8.9 GR2] [ISO/IEC 9075:1992 §13.3 GR1, §13.4
/// GR1] [EXTENSION] RULES.md D3680, D3533. Over a connection granted
/// `scroll`, a scrollable cursor and one read forward, each with rows to
/// come, are closed as their transaction ends by COMMIT, by ROLLBACK, or
/// by a request that ends it. A Fetch then fails with SQLSTATE 24000, the
/// cursor closed when its transaction ended, and an Execute after it opens
/// the cursor anew. Another end, then a Close, fails as of a cursor not
/// open, and a Fetch after it finds it not open. An Execute right after an
/// end opens it anew with no Fetch or Close between. A statement destroyed
/// and prepared again has no cursor closed with a transaction. Regression test (R-TEST-7). The cursor stayed in the
/// connection's table, so the next Execute failed with 24000, the cursor
/// open, until a Close.
#[test]
fn a_transaction_end_closes_every_cursor_of_the_connection() {
    let db = database();
    let server = start(&db, &[]);
    let mut raw = server.raw();
    raw.send(&Request::Hello {
        version: turborel_protocol::VERSION,
        user: "X".into(),
        mechanism: "trust".into(),
        initial: Vec::new(),
        capabilities: vec![turborel_protocol::capability::SCROLL.into()],
        attributes: Vec::new(),
        database: None,
        role: None,
    });
    assert!(matches!(raw.receive(), Some(Reply::Ready { .. })));
    raw.send(&Request::Prepare { statement: 1, sql: "SELECT K FROM T ORDER BY K".into() });
    assert!(matches!(raw.receive(), Some(Reply::Prepared { statement: 1, .. })));
    let ends = [("COMMIT", false), ("ROLLBACK", false), ("SELECT COUNT(*) FROM T", true)];
    for scroll in [true, false] {
        for end in ends {
            let what = format!("{} scrollable {scroll}", end.0);
            opened(&mut raw, scroll);
            ended(&mut raw, end);
            raw.send(&Request::Fetch { statement: 1, cursor: 0, rows: 1, orientation: Orientation::Next });
            let (state, message) = refused(&answer(&mut raw).1);
            assert_eq!(state, "24000", "{what}");
            assert!(message.contains("closed when its transaction ended"), "{what}: {message}");
            opened(&mut raw, scroll);
            assert_eq!(fetched(&mut raw), ["2"], "{what}: the cursor opened anew");
            ended(&mut raw, end);
            raw.send(&Request::Close { statement: 1, cursor: 0 });
            let (state, message) = refused(&answer(&mut raw).1);
            assert_eq!(state, "24000", "{what}");
            assert!(message.contains("not open"), "{what}: {message}");
            assert!(not_open(&mut raw), "{what}: closed, no more closed with its transaction");
            opened(&mut raw, scroll);
            ended(&mut raw, end);
            opened(&mut raw, scroll);
            ended(&mut raw, end);
        }
    }
    raw.send(&Request::Deallocate { statement: 1 });
    assert!(matches!(answer(&mut raw).1, Reply::Complete(_)), "no cursor of it left open");
    raw.send(&Request::Prepare { statement: 1, sql: "SELECT K FROM T".into() });
    assert!(matches!(raw.receive(), Some(Reply::Prepared { statement: 1, .. })));
    assert!(not_open(&mut raw), "the statement prepared again, its cursor never opened");
}
