//! Scrollable cursors over a connection granted `scroll` (RULES.md D3533)
//! [ISO/IEC 9075:1992 §13.3]. A prepared query's cursor is opened
//! scrollable and moved by each orientation, and stays open until it is
//! closed. A client not granted `scroll` is refused before it sends.

use std::net::TcpStream;

use turborel::db::Database;
use turborel::value::Value;
use turborel_client::connection::Connection;
use turborel_client::statements::Orientation;
use turborel_client::told::Offer;
use turborel_protocol::capability::SCROLL;

use crate::common::start;
use crate::negotiated::offering;

/// A database whose table X.T holds K from 1 to 5.
fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL)").unwrap();
    let s = db.session("X");
    s.run("INSERT INTO T VALUES (1), (2), (3), (4), (5)").unwrap();
    s.commit().unwrap();
    db
}

/// The keys of `rows`, as SQL shows them.
fn keys(rows: &[Vec<Value>]) -> Vec<String> {
    rows.iter().map(|r| r[0].to_string()).collect()
}

/// Verifies: [ISO/IEC 9075:1992 §13.3 GR2–GR5] [EXTENSION] RULES.md D3533.
/// Over a connection granted `scroll`, a prepared query's cursor opened
/// scrollable sends its first rows, and each fetch moves it by its
/// orientation, backward too. The first row sent is the one it moves to,
/// and each after the next. A move past either end gives no rows and
/// leaves the cursor open, so it is moved again after, until it is
/// closed (SQLSTATE 24000 after). A client not granted `scroll` is refused
/// before anything is sent, its connection kept, and its cursors fetch
/// NEXT as ever.
#[test]
fn a_scrollable_cursor_is_moved_over_a_connection() {
    let db = database();
    let server = start(&db, &[]);
    let mut c = server.connect("X");
    assert!(c.granted().has(SCROLL), "asked by default");
    let q = c.prepare("SELECT K FROM T ORDER BY K").unwrap();
    let at = (&q, 0);
    let first = c.open_scrollable(at, &[], 2).unwrap();
    assert_eq!((keys(&first.rows), first.more), (vec!["1".to_owned(), "2".to_owned()], true));
    let moved = |c: &mut Connection<TcpStream>, to: Orientation, rows: u32| {
        let batch = c.fetch_scrolled(at, to, rows).unwrap();
        (keys(&batch.rows).join(" "), batch.more)
    };
    assert_eq!(moved(&mut c, Orientation::Last, 1), ("5".to_owned(), true));
    assert_eq!(moved(&mut c, Orientation::Relative(-3), 2), ("2 3".to_owned(), true));
    assert_eq!(moved(&mut c, Orientation::Absolute(9), 0), (String::new(), false), "after the last");
    assert_eq!(moved(&mut c, Orientation::Prior, 0), ("5".to_owned(), false), "back from after the last");
    assert_eq!(moved(&mut c, Orientation::First, 0), ("1 2 3 4 5".to_owned(), false), "open past its last row");
    assert_eq!(moved(&mut c, Orientation::Absolute(-1), 1), ("5".to_owned(), true));
    c.close_numbered(at).unwrap();
    assert_eq!(c.fetch_scrolled(at, Orientation::First, 1).unwrap_err().sqlstate, "24000", "closed");
    let without = Offer::default().capabilities.into_iter().filter(|name| name != SCROLL).collect();
    let mut plain = offering(&server, Offer { capabilities: without, ..Offer::default() });
    assert!(!plain.granted().has(SCROLL));
    let p = plain.prepare("SELECT K FROM T ORDER BY K").unwrap();
    assert!(plain.open_scrollable((&p, 0), &[], 1).is_err(), "not granted, not sent");
    assert!(!plain.is_lost());
    let forward = plain.open_cursor(&p, &[], 2).unwrap();
    assert_eq!(keys(&forward.rows), ["1", "2"]);
    assert_eq!(keys(&plain.fetch(&p, 0).unwrap().rows), ["3", "4", "5"]);
}
