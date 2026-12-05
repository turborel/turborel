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
    let steps = [
        (Orientation::Next, Some("1"), "NEXT from before the first"),
        (Orientation::Last, Some("5"), "LAST"),
        (Orientation::Prior, Some("4"), "PRIOR"),
        (Orientation::First, Some("1"), "FIRST"),
        (Orientation::Absolute(-2), Some("4"), "ABSOLUTE from the last"),
        (Orientation::Relative(-2), Some("2"), "RELATIVE back"),
        (Orientation::Relative(0), Some("2"), "the row it is on"),
        (Orientation::Absolute(0), None, "before the first"),
        (Orientation::Next, Some("1"), "NEXT from before the first again"),
        (Orientation::Absolute(9), None, "after the last"),
        (Orientation::Next, None, "after the last still"),
        (Orientation::Prior, Some("5"), "PRIOR from after the last"),
        (Orientation::Relative(3), None, "RELATIVE past the last"),
        (Orientation::Absolute(3), Some("3"), "open past its last row"),
    ];
    for (to, row, what) in steps {
        assert_eq!(moved(&mut c, to).as_deref(), row, "{what}");
    }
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
