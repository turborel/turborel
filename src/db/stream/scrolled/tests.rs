//! Unit tests of a scrollable cursor's every orientation, and of its end
//! with its transaction.

use super::Orientation;
use crate::db::{Database, Scrolled, Session};
use crate::error::Code;

/// A session of `A`, whose table T holds the rows 1 to 5.
fn of_five() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1), (2), (3), (4), (5)").unwrap();
    s.commit().unwrap();
    (db, s)
}

/// The value of the row `c` moves to as `to` says, none for no data.
fn moved(c: &mut Scrolled, to: Orientation) -> Option<String> {
    c.fetch(to).unwrap().map(|row| row[0].to_string())
}

/// Verifies: [ISO/IEC 9075:1992 §13.3 GR2–GR5] [EXTENSION] RULES.md D3533.
/// A cursor made scrollable moves by each orientation, NEXT, PRIOR, FIRST,
/// LAST, ABSOLUTE and RELATIVE of either sign, and finds no data before
/// the first row or after the last, from where NEXT and PRIOR move on; it
/// keeps its columns, and stays open past its last row.
#[test]
fn a_scrollable_cursor_moves_by_every_orientation() {
    let (_db, s) = of_five();
    let cursor = s.open_cursor("SELECT K FROM T ORDER BY K").unwrap();
    let mut c = s.scrollable(cursor).unwrap();
    assert_eq!(c.columns().len(), 1);
    let one = |n: &str| Some(n.to_owned());
    assert_eq!(moved(&mut c, Orientation::Next), one("1"));
    assert_eq!(moved(&mut c, Orientation::Last), one("5"));
    assert_eq!(moved(&mut c, Orientation::Prior), one("4"));
    assert_eq!(moved(&mut c, Orientation::First), one("1"));
    assert_eq!(moved(&mut c, Orientation::Absolute(-2)), one("4"));
    assert_eq!(moved(&mut c, Orientation::Relative(-2)), one("2"));
    assert_eq!(moved(&mut c, Orientation::Relative(0)), one("2"), "the row it is on");
    assert_eq!(moved(&mut c, Orientation::Absolute(0)), None, "before the first");
    assert_eq!(moved(&mut c, Orientation::Next), one("1"));
    assert_eq!(moved(&mut c, Orientation::Absolute(9)), None, "after the last");
    assert_eq!(moved(&mut c, Orientation::Next), None, "after the last still");
    assert_eq!(moved(&mut c, Orientation::Prior), one("5"));
    assert_eq!(moved(&mut c, Orientation::Relative(3)), None);
    assert_eq!(moved(&mut c, Orientation::Absolute(3)), one("3"), "open past its last row");
}

/// Verifies: [X3.135-1986 §8.2 GR2] [EXTENSION] RULES.md D3533. A
/// scrollable cursor is closed as its transaction ends, so a FETCH after
/// fails with SQLCODE -501, even of a row it holds already.
#[test]
fn a_scrollable_cursor_ends_with_its_transaction() {
    let (_db, s) = of_five();
    let cursor = s.open_cursor("SELECT K FROM T ORDER BY K").unwrap();
    let mut c = s.scrollable(cursor).unwrap();
    assert!(moved(&mut c, Orientation::Last).is_some());
    s.commit().unwrap();
    assert_eq!(c.fetch(Orientation::First).unwrap_err().code, Code::Cursor);
}
