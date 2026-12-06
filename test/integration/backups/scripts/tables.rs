//! The round trip of SCRIPT DATABASE of schemas and base tables (RULES.md
//! D4170, D4171). The script remakes each kind of table with its columns,
//! constraints, periods, versioning, partitions, engine and options, and
//! WITH DATA its rows, foreign keys added after them.

use turborel::db::{Database, Session};

use super::{OWNER, owned, remade, same, script, script_rows};

/// The tables of the round trip, of every kind the family writes.
const TABLES: [&str; 12] = [
    "CREATE SCHEMA S",
    "CREATE TABLE S.KINDS (\
       ID INTEGER GENERATED ALWAYS AS IDENTITY (START WITH 10 INCREMENT BY 5) CONSTRAINT S.KINDS_ID NOT NULL, \
       NAME VARCHAR(20) DEFAULT 'none' NOT NULL, \
       CODE CHARACTER(3), \
       PRICE DECIMAL(9,2) DEFAULT 1.50, \
       DOUBLED DECIMAL(10,2) GENERATED ALWAYS AS (PRICE * 2), \
       WHO VARCHAR(128) DEFAULT CURRENT_USER, \
       MADE DATE DEFAULT CURRENT_DATE, \
       VALID_FROM DATE NOT NULL, VALID_TO DATE NOT NULL, \
       PERIOD FOR VALIDITY (VALID_FROM, VALID_TO), \
       CONSTRAINT S.KINDS_PK PRIMARY KEY (ID), \
       UNIQUE NULLS NOT DISTINCT (CODE), \
       CONSTRAINT S.KINDS_SPAN UNIQUE (NAME, VALIDITY WITHOUT OVERLAPS), \
       CONSTRAINT S.KINDS_PRICE CHECK (PRICE >= 0) DEFERRABLE INITIALLY DEFERRED)",
    "CREATE TABLE S.KEPT (K INTEGER PRIMARY KEY, V INTEGER, \
       SS TIMESTAMP(6) GENERATED ALWAYS AS ROW START, SE TIMESTAMP(6) GENERATED ALWAYS AS ROW END, \
       PERIOD FOR SYSTEM_TIME (SS, SE)) WITH SYSTEM VERSIONING",
    "CREATE GLOBAL TEMPORARY TABLE S.SCRATCH (A INTEGER DEFAULT 7) ON COMMIT PRESERVE ROWS",
    "CREATE TABLE S.WIDE (A INTEGER, REGION VARCHAR(10)) USING COLUMNSTORE WITH (COLUMNSTORE.ORDER = 'region')",
    "CREATE TABLE S.SALES (ID INTEGER, SOLD DATE, AMOUNT INTEGER) PARTITION BY RANGE (SOLD)",
    "CREATE TABLE S.S2025 PARTITION OF S.SALES FOR VALUES FROM (DATE '2025-01-01') TO (DATE '2026-01-01')",
    "CREATE TABLE S.REST PARTITION OF S.SALES DEFAULT",
    "CREATE TABLE S.A (ID INTEGER PRIMARY KEY, B_ID INTEGER)",
    "CREATE TABLE S.B (ID INTEGER PRIMARY KEY, A_ID INTEGER CONSTRAINT S.B_A REFERENCES S.A ON DELETE CASCADE)",
    "ALTER TABLE S.A ADD CONSTRAINT S.A_B FOREIGN KEY (B_ID) REFERENCES S.B (ID) MATCH FULL DEFERRABLE INITIALLY DEFERRED",
    "CREATE TABLE S.LIMITED (QTY INTEGER CONSTRAINT S.LIMITED_QTY CHECK (QTY <= (SELECT COUNT(*) FROM S.B)))",
];

/// The rows of the round trip. The two tables that reference each other
/// hold rows that reference each other.
const ROWS: [&str; 6] = [
    "INSERT INTO S.KINDS (NAME, CODE, PRICE, VALID_FROM, VALID_TO) VALUES \
       ('a', 'AAA', 2.50, DATE '2025-01-01', DATE '2026-01-01'), ('b', NULL, 3, DATE '2025-01-01', DATE '2026-01-01')",
    "INSERT INTO S.WIDE VALUES (1, 'north'), (2, 'south')",
    "INSERT INTO S.SALES VALUES (1, DATE '2025-03-01', 10), (2, DATE '2030-01-01', 20)",
    "INSERT INTO S.A VALUES (1, 1)",
    "INSERT INTO S.B VALUES (1, 1)",
    "INSERT INTO S.LIMITED VALUES (1)",
];

/// Runs `sql` in `s` in order, each by `Session::direct` as a script's
/// statements are, and commits.
fn committed_each(s: &Session, sql: &[&str]) {
    for one in sql {
        s.direct(one).unwrap_or_else(|e| panic!("{one}: {e}"));
    }
    s.commit().unwrap();
}

/// A database of `TABLES` holding `ROWS`.
fn made() -> Database {
    let db = owned();
    let s = db.session(OWNER);
    committed_each(&s, &TABLES);
    committed_each(&s, &ROWS);
    db
}

/// Verifies: [EXTENSION] RULES.md D4170. A schema's base tables of every
/// kind, identity, generated, defaulted and system-time columns, periods,
/// named constraints of each kind with their deferral modes, a
/// system-versioned, a global temporary, a column store table with its
/// options, and a partitioned table with its partitions, are remade with
/// their rows, as the Information Schema and every table show them. The
/// identity column goes on from where its generator stood.
#[test]
fn tables_of_every_kind_are_remade_with_their_rows() {
    let db = made();
    let copy = remade(&db, "WITH DATA");
    same(&db, &copy, &[OWNER]);
    let next = "INSERT INTO S.KINDS (NAME, CODE, VALID_FROM, VALID_TO) VALUES ('c', 'CCC', DATE '2027-01-01', DATE '2028-01-01')";
    for d in [&db, &copy] {
        committed_each(&d.session(OWNER), &[next]);
    }
    same(&db, &copy, &[OWNER]);
}

/// Verifies: [EXTENSION] RULES.md D4171. Each foreign key, and a CHECK
/// that reads another table, is added by an ALTER TABLE of the third
/// phase, after every row, so two tables whose rows reference each other
/// are loaded in any order.
#[test]
fn foreign_keys_are_added_after_the_rows() {
    let db = made();
    let rows = script_rows(&db.session(OWNER), "WITH DATA");
    let last_row = rows.iter().rposition(|r| r.get(1).map(String::as_str) == Some("ROW")).unwrap();
    for name in ["A_B", "B_A", "LIMITED_QTY"] {
        let added = rows.iter().position(|r| r.get(4).is_some_and(|s| s.contains(&format!("ADD CONSTRAINT S.{name} ")))).unwrap();
        assert!(added > last_row, "{name} is added after the rows");
        assert_eq!(rows.get(added).and_then(|r| r.first()).map(String::as_str), Some("3"));
    }
    let a_b = script(&db.session(OWNER), "").into_iter().find(|s| s.contains("S.A_B")).unwrap();
    assert_eq!(
        a_b,
        "ALTER TABLE S.A ADD CONSTRAINT S.A_B FOREIGN KEY (B_ID) REFERENCES S.B (ID) MATCH FULL ON UPDATE NO ACTION ON DELETE NO ACTION \
         DEFERRABLE INITIALLY DEFERRED"
    );
}

/// Verifies: [EXTENSION] RULES.md D4170. SCHEMA names the schemas whose
/// tables are written. Another user's schema is made by that user, named
/// with its AUTHORIZATION, and its tables are made by that user too.
#[test]
fn schemas_are_made_by_their_owners() {
    let db = made();
    db.create_user("U", b"secret").unwrap();
    committed_each(&db.session("U"), &["CREATE SCHEMA U", "CREATE TABLE U.MINE (A INTEGER)"]);
    let s = db.session(OWNER);
    let only = script(&s, "SCHEMA U");
    assert!(only.iter().all(|sql| !sql.contains("S.KINDS")), "{only:?}");
    let made = only.iter().position(|sql| sql == "CREATE SCHEMA U AUTHORIZATION U").unwrap();
    let switched = only.iter().position(|sql| sql == "SET SESSION AUTHORIZATION 'U'").unwrap();
    let table = only.iter().position(|sql| sql.starts_with("CREATE TABLE U.MINE (A INTEGER)")).unwrap();
    assert!(switched < made && made < table, "{only:?}");
    assert!(script(&s, "").iter().any(|sql| sql == "CREATE SCHEMA S"));
}

/// Verifies: [EXTENSION] RULES.md D4170. A column of a domain is written
/// of it, and a typed table by its type, its supertable, and its
/// self-referencing column, the UNIQUE and NOT NULL that column is given
/// left to the CREATE TABLE that gives them.
#[test]
fn typed_tables_and_domains_are_written_by_name() {
    let db = owned();
    let s = db.session(OWNER);
    committed_each(
        &s,
        &[
            "CREATE SCHEMA S",
            "CREATE DOMAIN S.POSITIVE AS INTEGER CHECK (VALUE > 0)",
            "CREATE TABLE S.HELD (N S.POSITIVE DEFAULT 1)",
            "CREATE TYPE S.PERSON AS (K INTEGER, AGE INTEGER) NOT FINAL REF IS SYSTEM GENERATED",
            "CREATE TYPE S.EMPLOYEE UNDER S.PERSON AS (PAY INTEGER) NOT FINAL",
            "CREATE TABLE S.PEOPLE OF S.PERSON (REF IS ID SYSTEM GENERATED, AGE WITH OPTIONS DEFAULT 18)",
            "CREATE TABLE S.STAFF OF S.EMPLOYEE UNDER S.PEOPLE",
        ],
    );
    let all = script(&s, "");
    let find = |head: &str| all.iter().find(|sql| sql.starts_with(head)).unwrap_or_else(|| panic!("{head} in {all:?}")).clone();
    assert!(find("CREATE TABLE S.HELD (N S.POSITIVE DEFAULT 1)").contains(" USING "));
    let people = find("CREATE TABLE S.PEOPLE OF S.PERSON (REF IS ID SYSTEM GENERATED, AGE WITH OPTIONS DEFAULT 18)");
    let staff = find("CREATE TABLE S.STAFF OF S.EMPLOYEE UNDER S.PEOPLE");
    for typed in [&people, &staff] {
        assert!(!typed.contains("NOT NULL") && !typed.contains("UNIQUE"), "{typed}");
    }
    assert!(!staff.contains("REF IS"), "{staff}");
}
