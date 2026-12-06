//! Unit tests of the syntax of the statements that hand a range's keys
//! off (RULES.md D3793).

use crate::ast::{Literal, RangeAction, SqlStatement, UserStatement};
use crate::parser::Parser;

/// The range and action `sql` parses to.
fn parsed(sql: &str) -> (u64, RangeAction) {
    let statement = Parser::new(sql).unwrap().sql_statement().unwrap();
    let SqlStatement::User(UserStatement::HandRange { range, action }) = statement else { panic!("{sql}: {statement:?}") };
    (range.0, action)
}

/// Verifies: [EXTENSION] RULES.md D3793. BOUND, SPLIT AT, MERGE INTO and
/// MOVE BOUNDARY TO parse after ALTER RANGE and its number, a key of one
/// or more literals, signed numbers among them, and the words in any
/// case; RESTORE still begins a restore.
#[test]
fn each_hand_off_parses() {
    assert!(matches!(parsed("ALTER RANGE 1 BOUND"), (1, RangeAction::Bound)));
    let (range, RangeAction::Split(key, into)) = parsed("alter range 2 split at app.t (-5, 'x') into range 7") else { panic!() };
    assert_eq!((range, into, key.table.ident.as_str(), key.table.auth.as_deref()), (2, 7, "T", Some("APP")));
    assert!(matches!(key.values.as_slice(), [Literal::Exact(_), Literal::Character(c)] if c == "x"));
    assert!(matches!(parsed("ALTER RANGE 3 MERGE INTO RANGE 4"), (3, RangeAction::Merge(4))));
    let (_, RangeAction::Move(moved)) = parsed("ALTER RANGE 5 MOVE BOUNDARY TO T (DATE '2026-12-06')") else { panic!() };
    assert!(matches!(moved.values.as_slice(), [Literal::Datetime(_)]));
    let restore = Parser::new("ALTER RANGE 3 RESTORE AS OF POSITION 9").unwrap().sql_statement().unwrap();
    assert!(matches!(restore, SqlStatement::User(UserStatement::RestoreRange { .. })));
}

/// Verifies: [EXTENSION] RULES.md D3793. A hand-off missing its key, its
/// target range or a word, or with a key of no literal, is a syntax error.
#[test]
fn a_hand_off_misspelt_is_refused() {
    for wrong in [
        "ALTER RANGE 1 BOUNDS",
        "ALTER RANGE 1 SPLIT AT T (1)",
        "ALTER RANGE 1 SPLIT AT T () INTO RANGE 2",
        "ALTER RANGE 1 SPLIT AT T (K) INTO RANGE 2",
        "ALTER RANGE 1 SPLIT T (1) INTO RANGE 2",
        "ALTER RANGE 1 MERGE INTO 2",
        "ALTER RANGE 1 MERGE INTO RANGE R",
        "ALTER RANGE 1 MOVE TO T (1)",
        "ALTER RANGE 1 MOVE BOUNDARY TO T",
    ] {
        assert!(Parser::new(wrong).unwrap().sql_statement().is_err(), "{wrong}");
    }
}
