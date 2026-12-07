//! The round trip of SCRIPT DATABASE of a database that holds objects of
//! every family at once (RULES.md D4160 to D4180). Its script, run in an
//! empty database, makes one whose script is the same, statement by
//! statement, and which holds the same, as the Information Schema and
//! every table's rows show it. The values the system drew, identities of
//! rows, of nodes and edges and of typed rows, go on in the copy from
//! where they stood.

use turborel::db::Database;
use turborel::error::Code;

use super::{OWNER, owned, replay, same, script};
use crate::common::rows;

/// The users and roles, made with no transaction open.
const PEOPLE: [&str; 4] =
    ["CREATE USER BOB WITH CERTIFICATE", "CREATE ROLE CLERK", "GRANT CLERK TO BOB", "SET DATABASE DIAGNOSTICS.LEVEL = 'WARNING'"];

/// The objects of schema S, of every family, and their rows, made by the
/// owner.
const OBJECTS: [&str; 39] = [
    "CREATE SCHEMA S",
    "CREATE COLLATION S.LOOSE FOR SQL_TEXT FROM CASE_INSENSITIVE NO PAD",
    "CREATE DOMAIN S.PRICE AS DECIMAL(9, 2) DEFAULT 0 CONSTRAINT S.PRICE_SIGN CHECK (VALUE >= 0)",
    "CREATE TYPE S.MONEY AS DECIMAL(9, 2) FINAL",
    "CREATE TYPE S.PERSON AS (NAME VARCHAR(20)) NOT FINAL REF IS SYSTEM GENERATED",
    "CREATE TYPE S.CLERK UNDER S.PERSON AS (DESK INTEGER) NOT FINAL",
    "CREATE SEQUENCE S.TICKETS START WITH 100 INCREMENT BY 10",
    "CREATE TABLE S.ITEMS (ID INTEGER GENERATED ALWAYS AS IDENTITY PRIMARY KEY, NAME VARCHAR(20) COLLATE S.LOOSE NOT NULL, \
     PRICE S.PRICE, DOUBLED DECIMAL(10, 2) GENERATED ALWAYS AS (PRICE * 2), COST S.MONEY)",
    "CREATE TABLE S.ORDERS (N INTEGER PRIMARY KEY, ITEM INTEGER REFERENCES S.ITEMS, QTY INTEGER CHECK (QTY > 0))",
    "CREATE TABLE S.LOG (N INTEGER, WHAT VARCHAR(20))",
    "CREATE TABLE S.PEOPLE OF S.PERSON (REF IS PID SYSTEM GENERATED)",
    "CREATE TABLE S.CLERKS OF S.CLERK UNDER S.PEOPLE",
    "CREATE TABLE S.CITIES (NAME VARCHAR(20)) AS NODE",
    "CREATE TABLE S.FOLK (NAME VARCHAR(20)) AS NODE",
    "CREATE TABLE S.LIVES (SINCE INTEGER, CONSTRAINT S.LIVES_LINK CONNECTION (S.FOLK TO S.CITIES) ON DELETE CASCADE) AS EDGE",
    "CREATE VIEW S.ORDERED AS SELECT NAME, SUM(QTY) AS QTY FROM S.ORDERS JOIN S.ITEMS ON ITEM = ID GROUP BY NAME",
    "CREATE FUNCTION S.TWICE (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X * 2",
    "CREATE VIEW S.TWICE_ORDERED AS SELECT NAME, S.TWICE(QTY) AS QTY2 FROM S.ORDERED",
    "CREATE PROCEDURE S.NOTE (IN X INTEGER) MODIFIES SQL DATA INSERT INTO S.LOG VALUES (X, 'noted')",
    "CREATE TRIGGER S.ORDERED_LOG AFTER INSERT ON S.ORDERS REFERENCING NEW ROW AS O FOR EACH ROW INSERT INTO S.LOG VALUES (O.N, 'ordered')",
    "CREATE ASSERTION S.FEW CHECK ((SELECT COUNT(*) FROM S.ORDERS) < 1000)",
    "CREATE INDEX ITEMS_NAME ON S.ITEMS (NAME)",
    "CREATE INDEX ORDERS_QTY ON S.ORDERS (QTY) USING hash",
    "CREATE VECTOR DISTANCE FUNCTION S.GAP (A VECTOR, B VECTOR) RETURNS FLOAT64 PROPERTIES (SYMMETRIC) LANGUAGE SQL AS 'VECTOR_DISTANCE(A, B, EUCLIDEAN) * 2'",
    "GRANT SELECT ON S.ORDERED TO CLERK",
    "GRANT INSERT (N, ITEM) ON S.ORDERS TO BOB WITH GRANT OPTION",
    "COMMENT ON TABLE S.ITEMS IS 'what is sold'",
    "INSERT INTO S.ITEMS (NAME, PRICE, COST) VALUES ('pen', 1.50, CAST(1.00 AS S.MONEY)), ('ink', 3, CAST(2.00 AS S.MONEY)), \
     ('pad', 2, CAST(1.50 AS S.MONEY))",
    "DELETE FROM S.ITEMS WHERE NAME = 'ink'",
    "INSERT INTO S.ORDERS VALUES (1, 1, 5), (2, 3, 2)",
    "SELECT NEXT VALUE FOR S.TICKETS FROM (VALUES (0)) AS X (Z)",
    "SELECT NEXT VALUE FOR S.TICKETS FROM (VALUES (0)) AS X (Z)",
    "INSERT INTO S.PEOPLE (NAME) VALUES ('ann'), ('gone'), ('cy')",
    "DELETE FROM S.PEOPLE WHERE NAME = 'gone'",
    "INSERT INTO S.CLERKS (NAME, DESK) VALUES ('dee', 4)",
    "INSERT INTO S.CITIES VALUES ('rome'), ('ghost'), ('oslo')",
    "DELETE FROM S.CITIES WHERE NAME = 'ghost'",
    "INSERT INTO S.FOLK VALUES ('ann'), ('bo')",
    "INSERT INTO S.LIVES ($FROM_ID, $TO_ID, SINCE) SELECT F.$NODE_ID, C.$NODE_ID, 2020 FROM S.FOLK F, S.CITIES C WHERE C.NAME = 'oslo'",
];

/// Runs `statements` as `who` of `db`, each committed alone.
fn each(db: &Database, who: &str, statements: &[&str]) {
    let s = db.session(who);
    for sql in statements {
        s.direct(sql).map_or_else(|e| panic!("{sql}: {e:?}"), drop);
        s.commit().unwrap();
    }
}

/// A database rich in objects: users and a role, a setting, a schema of
/// the owner's and one of BOB's, and in S a collation, a domain, distinct
/// and structured types, a sequence generator, tables of identities,
/// generated columns, domains, foreign keys and checks, a typed table
/// and its subtable, node and edge tables, views over views, a function,
/// a procedure, a trigger, an assertion, indexes, a distance function,
/// grants and a remark, its rows with gaps where rows were deleted.
fn rich() -> Database {
    let db = owned();
    each(&db, OWNER, &PEOPLE);
    each(&db, OWNER, &OBJECTS);
    db.schema("CREATE SCHEMA B AUTHORIZATION BOB").unwrap();
    each(
        &db,
        "BOB",
        &[
            "CREATE TABLE B.NOTES (N INTEGER PRIMARY KEY, T VARCHAR(20))",
            "INSERT INTO B.NOTES VALUES (1, 'hi')",
            "GRANT SELECT ON B.NOTES TO CLERK",
        ],
    );
    db
}

/// What a row inserted now into each table that draws its values is
/// given, and the next value of the sequence generator, in `db`. The
/// typed row's is its INSERT in the script.
fn drawn_next(db: &Database) -> Vec<String> {
    each(
        db,
        OWNER,
        &["INSERT INTO S.ITEMS (NAME) VALUES ('new')", "INSERT INTO S.PEOPLE (NAME) VALUES ('new')", "INSERT INTO S.CITIES VALUES ('new')"],
    );
    let s = db.session(OWNER);
    let mut out = Vec::new();
    for sql in [
        "SELECT ID FROM S.ITEMS WHERE NAME = 'new'",
        "SELECT $NODE_ID FROM S.CITIES WHERE NAME = 'new'",
        "SELECT NEXT VALUE FOR S.TICKETS FROM (VALUES (0)) AS X (Z)",
    ] {
        out.extend(rows(&s, sql).unwrap_or_else(|e| panic!("{sql}: {e:?}")));
    }
    s.commit().unwrap();
    // A reference is shown by no query, so the new person's is read as the
    // script writes it.
    let person = script(&s, "WITH DATA").into_iter().filter(|sql| sql.starts_with("INSERT INTO S.PEOPLE") && sql.contains("'new'"));
    out.extend(person);
    out
}

/// Verifies: [EXTENSION] RULES.md D4160, D4163, D4165, D4167, D4170 to
/// D4179. A database of objects of every family, with rows, is scripted
/// WITH DATA, and the script run in an empty database by its owner. The
/// copy's script is the database's, statement by statement, and the copy
/// holds the same, as the owner and BOB see it. A row inserted then into
/// a table of an identity column, a typed table and a node table, and
/// the sequence generator's next value, are the same in both, as each
/// generator goes on from where it stood.
#[test]
fn a_rich_database_round_trips() {
    let db = rich();
    let first = script(&db.session(OWNER), "WITH DATA");
    let copy = owned();
    replay(&copy, &first);
    let second = script(&copy.session(OWNER), "WITH DATA");
    for (a, b) in first.iter().zip(&second) {
        assert_eq!(a, b, "the copy's script is the database's");
    }
    assert_eq!(first.len(), second.len(), "as many statements");
    same(&db, &copy, &[OWNER, "BOB"]);
    assert_eq!(drawn_next(&db), drawn_next(&copy), "each generator goes on alike");
}

/// Verifies: [EXTENSION] RULES.md D4179. A node's identity is given a row
/// only by OVERRIDING SYSTEM VALUE, and only if it is one of the table's
/// own, not a node of another table. A self-referencing column's
/// generator is restarted in its family's maximal supertable alone, and a
/// node table's by RESTART alone, as the script restarts each.
#[test]
fn drawn_values_are_given_and_restarted_as_a_script_does() {
    let db = owned();
    each(&db, OWNER, &OBJECTS[..15]);
    each(&db, OWNER, &["INSERT INTO S.FOLK VALUES ('ann')"]);
    let s = db.session(OWNER);
    let folk = rows(&s, "SELECT $NODE_ID FROM S.FOLK").unwrap();
    let given = |overriding: &str| format!("INSERT INTO S.CITIES ($NODE_ID, NAME) {overriding}VALUES ('{}', 'x')", folk[0]);
    for (overriding, code, why) in [
        ("", Code::SyntaxRule, "a node's identity is given only by OVERRIDING SYSTEM VALUE"),
        ("OVERRIDING SYSTEM VALUE ", Code::Data, "the identity of another table's node is refused"),
    ] {
        let refused = s.run(&given(overriding)).err().unwrap_or_else(|| panic!("{why}"));
        s.rollback().unwrap();
        assert_eq!(refused.code, code, "{why}: {}", refused.msg);
    }
    each(
        &db,
        OWNER,
        &["ALTER TABLE S.CITIES ALTER COLUMN $NODE_ID RESTART WITH 40", "ALTER TABLE S.PEOPLE ALTER COLUMN PID RESTART WITH 7"],
    );
    let sub = s.run("ALTER TABLE S.CLERKS ALTER COLUMN PID RESTART WITH 9").err();
    s.rollback().unwrap();
    assert!(sub.is_some_and(|e| e.msg.contains("restarted in S.PEOPLE")), "a subtable's is restarted in its maximal supertable");
    each(&db, OWNER, &["INSERT INTO S.CITIES VALUES ('new')"]);
    let city = rows(&s, "SELECT $NODE_ID FROM S.CITIES WHERE NAME = 'new'").unwrap();
    assert!(city[0].ends_with(":40}"), "{city:?} goes on from 40");
}
