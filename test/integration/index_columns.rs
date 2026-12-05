//! The key parts of each index, a row a part, in
//! INFORMATION_SCHEMA.INDEX_COLUMNS, and the constraint an index enforces,
//! in INDEXES.CONSTRAINT_NAME (RULES.md D3576).

use turborel::db::Database;

use crate::common::rows;

/// Schema S's table T, whose column "A,B" holds a comma in its name, with
/// a primary key, a named UNIQUE constraint of two columns, and an index
/// of a column and an expression. S is the database's owner.
fn indexed() -> Database {
    let db = Database::new();
    db.create_user("S", b"x").unwrap();
    db.set_owner("S").unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION S
           CREATE TABLE T (ID INTEGER PRIMARY KEY, \"A,B\" INTEGER, C INTEGER, CONSTRAINT AB_C UNIQUE (\"A,B\", C))",
    )
    .unwrap();
    db.session("S").run("CREATE INDEX T_EXPR ON T (C, (ID + C))").unwrap();
    db
}

/// The parts INDEX_COLUMNS lists of T's indexes to `user`, in order.
fn parts(db: &Database, user: &str) -> Vec<String> {
    let listed = "SELECT INDEX_NAME, ORDINAL_POSITION, COLUMN_NAME, EXPRESSION FROM INFORMATION_SCHEMA.INDEX_COLUMNS \
                  WHERE TABLE_SCHEMA = 'S' AND TABLE_NAME = 'T' ORDER BY INDEX_NAME, ORDINAL_POSITION";
    rows(&db.session(user), listed).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3576. INDEX_COLUMNS has a row for each
/// key part of each index, in key order from 1. A column's part names the
/// column, its name read whole though it holds a comma, which
/// INDEXES.COLUMN_NAMES writes among the others by commas. An expression's
/// part has its text as written and no column. INDEXES names the UNIQUE
/// or PRIMARY KEY constraint each index enforces, and none of an index
/// CREATE INDEX made.
#[test]
fn each_key_part_is_a_row_and_a_constraints_index_names_it() {
    let db = indexed();
    assert_eq!(
        parts(&db, "S"),
        [
            "S.T.UNIQUE1,1,ID,NULL",
            "S.T.UNIQUE2,1,A,B,NULL",
            "S.T.UNIQUE2,2,C,NULL",
            "T_EXPR,1,C,NULL",
            "T_EXPR,2,NULL,ID + C",
        ]
    );
    let named = "SELECT INDEX_NAME, COLUMN_NAMES, CONSTRAINT_NAME FROM INFORMATION_SCHEMA.INDEXES \
                 WHERE TABLE_SCHEMA = 'S' AND TABLE_NAME = 'T' ORDER BY INDEX_NAME";
    assert_eq!(
        rows(&db.session("S"), named).unwrap(),
        ["S.T.UNIQUE1,ID,T_PRIMARY1", "S.T.UNIQUE2,A,B, C,AB_C", "T_EXPR,C, (ID + C),NULL"]
    );
}

/// Verifies: [EXTENSION] RULES.md D3576. A user sees the parts of the
/// indexes of the tables it holds a privilege on, as INDEXES shows it
/// their indexes, and none before it is granted one. A holder of MONITOR
/// sees them as any user does, since an index's columns are its table's
/// definition, not what the server runs. MC/DC of a table shown is a
/// privilege held (shown) against none (not shown).
#[test]
fn a_user_sees_the_parts_of_the_tables_it_holds_a_privilege_on() {
    let db = indexed();
    db.create_user("BOB", b"x").unwrap();
    db.create_user("MO", b"x").unwrap();
    let s = db.session("S");
    s.run("GRANT MONITOR TO MO").unwrap();
    s.commit().unwrap();
    assert!(parts(&db, "BOB").is_empty(), "no privilege");
    assert!(parts(&db, "MO").is_empty(), "MONITOR holds none on the table");
    s.run("GRANT SELECT ON T TO BOB").unwrap();
    s.commit().unwrap();
    assert_eq!(parts(&db, "BOB"), parts(&db, "S"), "a privilege held");
}
