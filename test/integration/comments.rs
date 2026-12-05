//! \[EXTENSION\] COMMENT ON and the REMARKS of the Information Schema
//! (RULES.md D3580 to D3586). Every kind of object takes a remark, which
//! the view that lists it shows. NULL or an empty text takes it away. The
//! right to it is the right to alter its object. A remark goes with its
//! object and follows a rename, and it is kept through a crash, a
//! checkpoint, a close and a backup.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::BackupOptions;
use turborel::error::Code;

use crate::backups::{dir_target, open, options, restored};
use crate::common::{Scratch, failure, rows};
use crate::roles::committed;

/// The objects ANN makes before its remarks, one of each kind a view lists.
const OBJECTS: &[&str] = &[
    "CREATE TABLE T (K INTEGER CONSTRAINT T_PK PRIMARY KEY, V INTEGER)",
    "CREATE TABLE H (K INTEGER)",
    "CREATE TABLE LOOSE (K INTEGER)",
    "CREATE TABLE R (K INTEGER, V INTEGER)",
    "CREATE VIEW W AS SELECT K FROM T",
    "CREATE DOMAIN D AS INTEGER CONSTRAINT D_POS CHECK (VALUE > 0)",
    "CREATE ASSERTION A CHECK (NOT EXISTS (SELECT * FROM T WHERE V < 0))",
    "CREATE COLLATION C FOR SQL_TEXT FROM UNICODE PAD SPACE",
    "CREATE SEQUENCE S",
    "CREATE TYPE PT AS (X INTEGER) NOT FINAL",
    "CREATE FUNCTION F (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X",
    "CREATE TRIGGER TR AFTER INSERT ON T REFERENCING NEW AS N FOR EACH ROW INSERT INTO H VALUES (N.K)",
    "CREATE MODULE M FUNCTION ONE () RETURNS INTEGER CONTAINS SQL RETURN 1; END MODULE",
    "CREATE ROLE CLERK",
    "CREATE EMBEDDING MODEL WORDS WITH (TYPE = 'HASH_DENSE', DIMENSIONS = 4)",
    "CREATE TABLE DOCS (ID INTEGER PRIMARY KEY, BODY VARCHAR(200))",
    "CREATE TABLE CHUNKS (DOC INTEGER, N INTEGER, PIECE VARCHAR(200), E VECTOR(4), VER VARCHAR(100))",
    "CREATE VECTOR PIPELINE P SOURCE DOCS (ID, BODY) CHUNK BY WORDS MAX 2 EMBED USING WORDS TARGET CHUNKS (DOC, N, PIECE, E, VER)",
    "CREATE TABLE PERSON (ID INTEGER PRIMARY KEY)",
    "CREATE PROPERTY GRAPH G VERTEX TABLES (PERSON)",
    "CREATE GRAPH TYPE GT { NODE CITY {NAME STRING} }",
    "CREATE GRAPH NET TYPED GT",
    "CREATE XQUERY MODULE LIB AS 'module namespace n = \"urn:n\"; declare function n:one() as xs:integer { 1 };'",
];

/// Each kind of object, as COMMENT ON names it, and the query of the view
/// that shows its remark, null shown as `-`.
const KINDS: &[(&str, &str)] = &[
    ("SCHEMA ANN", "SCHEMATA WHERE SCHEMA_NAME = 'ANN'"),
    ("TABLE T", "TABLES WHERE TABLE_NAME = 'T'"),
    ("VIEW W", "VIEWS WHERE TABLE_NAME = 'W'"),
    ("COLUMN T.V", "COLUMNS WHERE TABLE_NAME = 'T' AND COLUMN_NAME = 'V'"),
    ("CONSTRAINT T_PK ON T", "TABLE_CONSTRAINTS WHERE CONSTRAINT_NAME = 'T_PK'"),
    ("DOMAIN D", "DOMAINS WHERE DOMAIN_NAME = 'D'"),
    ("CONSTRAINT D_POS ON DOMAIN D", "DOMAIN_CONSTRAINTS WHERE CONSTRAINT_NAME = 'D_POS'"),
    ("ASSERTION A", "ASSERTIONS WHERE CONSTRAINT_NAME = 'A'"),
    ("COLLATION C", "COLLATIONS WHERE COLLATION_NAME = 'C'"),
    ("SEQUENCE S", "SEQUENCES WHERE SEQUENCE_NAME = 'S'"),
    ("TYPE PT", "USER_DEFINED_TYPES WHERE USER_DEFINED_TYPE_NAME = 'PT'"),
    ("FUNCTION F (INTEGER)", "ROUTINES WHERE ROUTINE_NAME = 'F'"),
    ("TRIGGER TR", "TRIGGERS WHERE TRIGGER_NAME = 'TR'"),
    ("MODULE M", "MODULES WHERE MODULE_NAME = 'M'"),
    ("INDEX IX", "INDEXES WHERE INDEX_NAME = 'IX'"),
    ("PROPERTY GRAPH G", "PROPERTY_GRAPHS WHERE PROPERTY_GRAPH_NAME = 'G'"),
    ("GRAPH TYPE GT", "GRAPH_TYPES WHERE GRAPH_TYPE_NAME = 'GT'"),
    ("GRAPH NET", "GQL_GRAPHS WHERE GRAPH_NAME = 'NET'"),
    ("EMBEDDING MODEL WORDS", "EMBEDDING_MODELS WHERE MODEL_NAME = 'WORDS'"),
    ("VECTOR PIPELINE P", "VECTOR_PIPELINES WHERE PIPELINE_NAME = 'P'"),
    ("ROLE CLERK", "APPLICABLE_ROLES WHERE ROLE_NAME = 'CLERK'"),
    ("USER ANN", "USERS WHERE USER_NAME = 'ANN'"),
    ("DATABASE TURBOREL", "INFORMATION_SCHEMA_CATALOG_NAME"),
];

/// A database in memory whose owner ANN has made `OBJECTS` and the index
/// IX, with BOB a user of no right. LOOSE and R are read by no other
/// object, so they are dropped and renamed freely.
fn shop() -> Database {
    let db = Database::new();
    db.create_user("ANN", b"x").unwrap();
    db.create_user("BOB", b"x").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    committed(&db, "ANN", OBJECTS);
    committed(&db, "ANN", &["CREATE INDEX IX ON T (V)"]);
    db
}

/// The remark `user` sees in the view that `view` reads, `-` for null.
fn remark(db: &Database, user: &str, view: &str) -> Vec<String> {
    let s = db.session(user);
    let sql = format!("SELECT COALESCE(REMARKS, '-') FROM INFORMATION_SCHEMA.{view}");
    let found = rows(&s, &sql).unwrap_or_else(|c| panic!("{sql}: {c:?}"));
    s.commit().unwrap();
    found
}

/// The SQLCODE class and SQLSTATE of the refusal of `sql` run by `user`.
fn refusal(db: &Database, user: &str, sql: &str) -> (Code, String) {
    let s = db.session(user);
    let found = failure(s.run(sql));
    s.rollback().unwrap();
    found
}

/// Verifies: [EXTENSION] RULES.md D3580, D3581, D3585. A remark is set
/// on each kind of object and shown in the REMARKS of the view that lists
/// it, none before. A second remark replaces the first, and NULL and an
/// empty text each take it away. A remark on an XQuery module, which no
/// view lists, is set and taken away.
#[test]
fn every_kind_takes_a_remark_its_view_shows() {
    let db = shop();
    for (object, view) in KINDS {
        assert_eq!(remark(&db, "ANN", view), ["-"], "{object} has none yet");
        committed(&db, "ANN", &[&format!("COMMENT ON {object} IS 'first'"), &format!("COMMENT ON {object} IS 'of {object}'")]);
        assert_eq!(remark(&db, "ANN", view), [format!("of {object}")], "{object}");
    }
    for (n, (object, view)) in KINDS.iter().enumerate() {
        let gone = if n % 2 == 0 { "NULL" } else { "''" };
        committed(&db, "ANN", &[&format!("COMMENT ON {object} IS {gone}")]);
        assert_eq!(remark(&db, "ANN", view), ["-"], "{object} IS {gone}");
    }
    committed(&db, "ANN", &["COMMENT ON XQUERY MODULE LIB IS 'kept'", "COMMENT ON XQUERY MODULE LIB IS NULL"]);
}

/// Verifies: [EXTENSION] RULES.md D3581, D3585. COMMENT ON is refused
/// SQLCODE -103 for an object not there, a view named as one that is not,
/// a column or constraint its table lacks, a routine of no such
/// signature, and another catalog's schema (3F000) or database. A remark
/// longer than REMARKS holds is refused SQLCODE -301 and SQLSTATE 22001.
/// COMMENT not followed by ON leaves a column of that name usable.
#[test]
fn a_remark_on_what_is_not_there_is_refused() {
    let db = shop();
    let rule = (Code::SyntaxRule, "42000".to_owned());
    for sql in [
        "COMMENT ON TABLE NOPE IS 'x'",
        "COMMENT ON VIEW T IS 'x'",
        "COMMENT ON COLUMN T.NOPE IS 'x'",
        "COMMENT ON CONSTRAINT NOPE ON T IS 'x'",
        "COMMENT ON CONSTRAINT T_PK ON DOMAIN D IS 'x'",
        "COMMENT ON FUNCTION F (VARCHAR(3)) IS 'x'",
        "COMMENT ON INDEX NOPE IS 'x'",
        "COMMENT ON ROLE NOPE IS 'x'",
        "COMMENT ON USER NOPE IS 'x'",
        "COMMENT ON DATABASE ELSEWHERE IS 'x'",
        "COMMENT ON SEQUENCE T IS 'x'",
    ] {
        assert_eq!(refusal(&db, "ANN", sql), rule, "{sql}");
    }
    assert_eq!(refusal(&db, "ANN", "COMMENT ON SCHEMA ELSEWHERE.ANN IS 'x'"), (Code::SyntaxRule, "3F000".to_owned()));
    assert_eq!(refusal(&db, "ANN", "COMMENT ON SCHEMA NOPE IS 'x'"), (Code::SyntaxRule, "3F000".to_owned()));
    let long = format!("COMMENT ON TABLE T IS '{}'", "x".repeat(32_768));
    assert_eq!(refusal(&db, "ANN", &long), (Code::Data, "22001".to_owned()), "a remark too long");
    committed(&db, "ANN", &[&format!("COMMENT ON TABLE T IS '{}'", "x".repeat(32_767))]);
    committed(&db, "ANN", &["CREATE TABLE COMMENT (COMMENT INTEGER)", "INSERT INTO COMMENT VALUES (1)"]);
}

/// Verifies: [EXTENSION] RULES.md D3585. A remark on an object not there
/// is refused with the SQLCODE and SQLSTATE that DROP, ALTER or GRANT
/// give for that object, kind by kind, so a client handles each alike.
#[test]
fn a_missing_object_is_refused_as_drop_and_alter_refuse_it() {
    let db = shop();
    for (remarked, other) in [
        ("COMMENT ON TABLE NOPE IS 'x'", "DROP TABLE NOPE CASCADE"),
        ("COMMENT ON TABLE NOPE IS 'x'", "GRANT SELECT ON NOPE TO BOB"),
        ("COMMENT ON VIEW NOPE IS 'x'", "DROP VIEW NOPE CASCADE"),
        ("COMMENT ON COLUMN T.NOPE IS 'x'", "ALTER TABLE T DROP COLUMN NOPE RESTRICT"),
        ("COMMENT ON CONSTRAINT NOPE ON T IS 'x'", "ALTER TABLE T DROP CONSTRAINT NOPE RESTRICT"),
        ("COMMENT ON SEQUENCE NOPE IS 'x'", "DROP SEQUENCE NOPE RESTRICT"),
        ("COMMENT ON DOMAIN NOPE IS 'x'", "DROP DOMAIN NOPE RESTRICT"),
        ("COMMENT ON FUNCTION NOPE (INTEGER) IS 'x'", "DROP FUNCTION NOPE (INTEGER) RESTRICT"),
        ("COMMENT ON INDEX NOPE IS 'x'", "DROP INDEX NOPE"),
        ("COMMENT ON ROLE NOPE IS 'x'", "DROP ROLE NOPE RESTRICT"),
        ("COMMENT ON SCHEMA NOPE IS 'x'", "DROP SCHEMA NOPE CASCADE"),
    ] {
        assert_eq!(refusal(&db, "ANN", remarked), refusal(&db, "ANN", other), "{remarked} as {other}");
    }
    assert_eq!(refusal(&db, "ANN", "COMMENT ON USER NOPE IS 'x'"), failure(db.drop_user("NOPE")), "a user");
}

/// Verifies: [EXTENSION] RULES.md D3584. BOB, who owns no schema of ANN's
/// and holds no role WITH ADMIN OPTION, is refused each remark, SQLCODE
/// -104, nothing set. The database has an owner, ANN, so BOB is refused
/// the database's remark too. Granted CLERK WITH ADMIN OPTION, BOB sets
/// its remark.
#[test]
fn only_who_may_alter_an_object_remarks_on_it() {
    let db = shop();
    let privilege = (Code::Privilege, "42000".to_owned());
    let objects = ["TABLE ANN.T", "COLUMN ANN.T.V", "SCHEMA ANN", "INDEX IX", "FUNCTION ANN.F(INTEGER)", "ROLE CLERK", "DATABASE TURBOREL"];
    for object in objects {
        assert_eq!(refusal(&db, "BOB", &format!("COMMENT ON {object} IS 'x'")), privilege, "{object}");
    }
    assert_eq!(remark(&db, "ANN", "TABLES WHERE TABLE_NAME = 'T'"), ["-"]);
    committed(&db, "ANN", &["GRANT CLERK TO BOB WITH ADMIN OPTION"]);
    committed(&db, "BOB", &["COMMENT ON ROLE CLERK IS 'by bob'"]);
    assert_eq!(remark(&db, "ANN", "APPLICABLE_ROLES WHERE ROLE_NAME = 'CLERK' AND GRANTEE = 'ANN'"), ["by bob"]);
    assert_eq!(refusal(&db, "BOB", "COMMENT ON USER BOB IS 'x'"), privilege, "a user of no USER_ADMIN, even of itself");
}

/// Verifies: [EXTENSION] RULES.md D3583. A remark goes with its object.
/// A table, a column, an index, a role and a user dropped and made again
/// have none, and a schema dropped CASCADE takes the remarks of all it
/// held. A table renamed keeps its remark and its columns', and
/// a column renamed keeps its own. A remark rolled back is not kept.
#[test]
fn a_remark_goes_with_its_object_and_follows_a_rename() {
    let db = shop();
    let remarked = [
        "COMMENT ON TABLE LOOSE IS 'loose'",
        "COMMENT ON COLUMN R.V IS 'v'",
        "COMMENT ON TABLE R IS 'r'",
        "COMMENT ON ROLE CLERK IS 'c'",
        "COMMENT ON USER BOB IS 'b'",
    ];
    committed(&db, "ANN", &remarked);
    committed(&db, "ANN", &["COMMENT ON INDEX IX IS 'ix'"]);
    committed(
        &db,
        "ANN",
        &["DROP TABLE LOOSE RESTRICT", "CREATE TABLE LOOSE (K INTEGER)", "DROP ROLE CLERK RESTRICT", "CREATE ROLE CLERK"],
    );
    assert_eq!(remark(&db, "ANN", "TABLES WHERE TABLE_NAME = 'LOOSE'"), ["-"], "LOOSE made again");
    assert_eq!(remark(&db, "ANN", "APPLICABLE_ROLES WHERE ROLE_NAME = 'CLERK'"), ["-"], "CLERK made again");
    db.session("ANN").run("DROP INDEX IX").unwrap();
    committed(&db, "ANN", &["CREATE INDEX IX ON T (V)"]);
    assert_eq!(remark(&db, "ANN", "INDEXES WHERE INDEX_NAME = 'IX'"), ["-"], "IX made again");
    db.drop_user("BOB").unwrap();
    db.create_user("BOB", b"x").unwrap();
    assert_eq!(remark(&db, "ANN", "USERS WHERE USER_NAME = 'BOB'"), ["-"], "BOB made again");
    committed(&db, "ANN", &["ALTER TABLE R RENAME COLUMN V TO VALUE_OF", "ALTER TABLE R RENAME TO RR"]);
    assert_eq!(remark(&db, "ANN", "TABLES WHERE TABLE_NAME = 'RR'"), ["r"]);
    assert_eq!(remark(&db, "ANN", "COLUMNS WHERE TABLE_NAME = 'RR' AND COLUMN_NAME = 'VALUE_OF'"), ["v"]);
    committed(&db, "ANN", &["ALTER TABLE RR DROP COLUMN VALUE_OF RESTRICT", "ALTER TABLE RR ADD COLUMN VALUE_OF INTEGER"]);
    assert_eq!(remark(&db, "ANN", "COLUMNS WHERE TABLE_NAME = 'RR' AND COLUMN_NAME = 'VALUE_OF'"), ["-"], "a column made again");
    let s = db.session("ANN");
    s.run("COMMENT ON TABLE RR IS 'rolled back'").unwrap();
    s.rollback().unwrap();
    assert_eq!(remark(&db, "ANN", "TABLES WHERE TABLE_NAME = 'RR'"), ["r"]);
    let lib = "CREATE SCHEMA LIB AUTHORIZATION ANN CREATE TABLE L (K INTEGER)";
    db.schema(lib).unwrap();
    committed(&db, "ANN", &["COMMENT ON TABLE LIB.L IS 'l'", "COMMENT ON SCHEMA LIB IS 'lib'", "DROP SCHEMA LIB CASCADE"]);
    db.schema(lib).unwrap();
    assert_eq!(remark(&db, "ANN", "TABLES WHERE TABLE_SCHEMA = 'LIB'"), ["-"]);
    assert_eq!(remark(&db, "ANN", "SCHEMATA WHERE SCHEMA_NAME = 'LIB'"), ["-"]);
}

/// The remarks a test of keeping compares: those of table T, column T.V,
/// role CLERK, user BOB and the database.
fn kept(db: &Database) -> Vec<String> {
    let views = [
        "TABLES WHERE TABLE_NAME = 'T'",
        "COLUMNS WHERE TABLE_NAME = 'T' AND COLUMN_NAME = 'V'",
        "APPLICABLE_ROLES WHERE ROLE_NAME = 'CLERK'",
        "USERS WHERE USER_NAME = 'BOB'",
        "INFORMATION_SCHEMA_CATALOG_NAME",
    ];
    views.iter().flat_map(|v| remark(db, "ANN", v)).collect()
}

/// A database kept in `dir`, the users ANN and BOB, ANN's table T and role
/// CLERK.
fn opened_shop(dir: &std::path::Path, clock: &Arc<FixedClock>) -> Database {
    let db = open(dir, clock);
    db.create_user("ANN", b"x").unwrap();
    db.create_user("BOB", b"x").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    committed(&db, "ANN", &["CREATE TABLE T (K INTEGER, V INTEGER)", "CREATE ROLE CLERK"]);
    db
}

/// Verifies: [EXTENSION] RULES.md D3580, D3582, D3583; [DESIGN] RULES.md
/// D25. The remarks are logged and imaged. After a crash, those made
/// before a checkpoint come back from its image, and those made or taken
/// away after it, and a drop, from the log. After a clean close they come
/// from a checkpoint taken once recovered.
#[test]
fn remarks_are_kept_through_a_crash_a_checkpoint_and_a_close() {
    let scratch = Scratch::new("remarks-reopen");
    let clock = Arc::new(FixedClock::at(1_000));
    let dir = scratch.path("db");
    let db = opened_shop(&dir, &clock);
    committed(&db, "ANN", &["COMMENT ON TABLE T IS 'the table'", "COMMENT ON COLUMN T.V IS 'gone later'", "COMMENT ON USER BOB IS 'bob'"]);
    db.checkpoint().unwrap();
    let after = ["COMMENT ON COLUMN T.V IS NULL", "COMMENT ON ROLE CLERK IS 'clerks'", "COMMENT ON DATABASE TURBOREL IS 'shop'"];
    committed(&db, "ANN", &after);
    committed(&db, "ANN", &["CREATE TABLE GONE (K INTEGER)", "COMMENT ON TABLE GONE IS 'x'", "DROP TABLE GONE RESTRICT"]);
    drop(db);
    let want = ["the table", "-", "clerks", "bob", "shop"];
    let (db, _) = crate::common::reopened_after_crash(&dir);
    assert_eq!(kept(&db), want, "replayed");
    committed(&db, "ANN", &["CREATE TABLE GONE (K INTEGER)"]);
    assert_eq!(remark(&db, "ANN", "TABLES WHERE TABLE_NAME = 'GONE'"), ["-"], "dropped with its table on replay");
    db.checkpoint().unwrap();
    db.close().unwrap();
    let db = open(&dir, &clock);
    assert_eq!(kept(&db), want, "from the image");
}

/// Verifies: [EXTENSION] RULES.md D3580, D3582. A backup keeps the
/// remarks, and a restore brings them back as they were at the backup.
#[test]
fn a_backup_restores_the_remarks() {
    let scratch = Scratch::new("remarks-backup");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = opened_shop(&scratch.path("db"), &clock);
    committed(&db, "ANN", &["COMMENT ON TABLE T IS 'backed up'", "COMMENT ON ROLE CLERK IS 'clerks'"]);
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    committed(&db, "ANN", &["COMMENT ON TABLE T IS 'after'", "COMMENT ON ROLE CLERK IS NULL"]);
    let back = restored(&options(&scratch.path("back"), &location), &clock);
    assert_eq!(kept(&back), ["backed up", "-", "clerks", "-", "-"], "as at the backup");
}
