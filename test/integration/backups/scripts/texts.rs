//! The round trip of SCRIPT DATABASE of the family texts (RULES.md D4160,
//! D4174, D4175). Each test makes the tables its texts read in the
//! database and in its copy alike, and runs in the copy the statements of
//! the script that make the texts, so it shows them whether or not the
//! script makes the tables too.

use turborel::db::Database;

use super::{OWNER, owned, replay, same, script_rows};
use crate::common::rows;

/// The kinds of the statements of the family.
const KINDS: [&str; 9] = ["VIEW", "FUNCTION", "PROCEDURE", "METHOD", "MODULE", "TRIGGER", "ASSERTION", "XML SCHEMA", "XQUERY MODULE"];

/// The kinds of the statements that change whom the script acts as, or
/// end a transaction.
const SESSION: [&str; 2] = ["AUTHORIZATION", "COMMIT"];

/// A registered XML Schema's document.
const PLAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="n" type="xs:integer"/></xs:schema>"#;

/// A registered XQuery module's text.
const NOTES: &str = "module namespace n = \"urn:notes\"; declare function n:shout($s as xs:string) as xs:string { fn:upper-case($s) };";

/// What the texts read, made in a database and its copy alike. A schema
/// S, its tables T and AUDIT, and a distinct type D with a method.
const BASE: [&str; 5] = [
    "CREATE SCHEMA S",
    "CREATE TABLE S.T (A INTEGER PRIMARY KEY, B INTEGER)",
    "CREATE TABLE S.AUDIT (A INTEGER)",
    "CREATE TYPE S.D AS INTEGER FINAL METHOD TWICE () RETURNS INTEGER CONTAINS SQL",
    "COMMIT",
];

/// Runs `statements` in `db` as its owner.
fn run(db: &Database, statements: &[&str]) {
    replay(db, &statements.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
}

/// Whether `row` of a script is a statement of the family, or one the
/// family's statements need before them.
fn kept(row: &[String]) -> bool {
    let [_, kind, _, _, sql] = row else { panic!("a script's row has five columns") };
    KINDS.contains(&kind.as_str()) || SESSION.contains(&kind.as_str()) || sql.starts_with("SET SCHEMA")
}

/// The statements of the family of `SCRIPT DATABASE tail` of `db`.
fn texts_of(db: &Database, tail: &str) -> Vec<String> {
    let rows = script_rows(&db.session(OWNER), tail);
    rows.into_iter().filter(|r| kept(r)).map(|mut r| r.pop().unwrap()).collect()
}

/// A copy of `db`, made of `base` then the family's statements of its
/// script `SCRIPT DATABASE tail`.
fn copied(db: &Database, base: &[&str], tail: &str) -> Database {
    let copy = owned();
    run(&copy, base);
    replay(&copy, &texts_of(db, tail));
    copy
}

/// `BASE`, and a routine made first, so a specific name made in a copy so
/// set up is not the one made in the database.
const SPARED: [&str; 7] =
    [BASE[0], BASE[1], BASE[2], BASE[3], BASE[4], "CREATE FUNCTION S.SPARE () RETURNS INTEGER CONTAINS SQL RETURN 0", "COMMIT"];

/// A database of each kind of the family. Views, one over another, with
/// either check option; functions, one called in another and one in a
/// view; a procedure; a method; a module whose function calls one of
/// the schema's; a trigger; two assertions, one deferred; a registered
/// XML Schema and an XQuery module. Each routine names its specific name.
/// The names are written without their schema, which is S, the default.
fn texts() -> Database {
    let db = owned();
    run(&db, &BASE);
    let xml = format!("CREATE XML SCHEMA P LOCATION 'p.xsd' AS '{PLAIN}'");
    let xquery = format!("CREATE XQUERY MODULE NOTES_LIB AS '{}'", NOTES.replace('\'', "''"));
    run(
        &db,
        &[
            "SET SCHEMA 'S'",
            "CREATE VIEW V1 AS SELECT A, B FROM T WHERE B > 0 WITH LOCAL CHECK OPTION",
            "CREATE VIEW V2 (C) AS SELECT A FROM V1 WITH CHECK OPTION",
            "CREATE FUNCTION DOUBLED (X INTEGER) RETURNS INTEGER SPECIFIC DOUBLED_ONE CONTAINS SQL RETURN X * 2",
            "CREATE FUNCTION QUADRUPLED (X INTEGER) RETURNS INTEGER SPECIFIC QUADRUPLED_ONE CONTAINS SQL RETURN DOUBLED(DOUBLED(X))",
            "CREATE VIEW V3 (Q) AS SELECT QUADRUPLED(C) FROM V2",
            "CREATE PROCEDURE NOTED (IN X INTEGER) SPECIFIC NOTED_ONE MODIFIES SQL DATA INSERT INTO AUDIT (A) VALUES (X)",
            "CREATE METHOD TWICE () RETURNS INTEGER FOR D RETURN CAST(SELF AS INTEGER) * 2",
            "CREATE MODULE M FUNCTION EIGHT () RETURNS INTEGER SPECIFIC EIGHT_ONE CONTAINS SQL RETURN QUADRUPLED(2); END MODULE",
            "CREATE TRIGGER TR AFTER INSERT ON T REFERENCING NEW ROW AS N FOR EACH ROW INSERT INTO AUDIT (A) VALUES (N.A)",
            "CREATE ASSERTION SMALL CHECK (NOT EXISTS (SELECT * FROM T WHERE A > 1000)) DEFERRABLE INITIALLY DEFERRED",
            "CREATE ASSERTION FEW CHECK ((SELECT COUNT(*) FROM AUDIT) < 100)",
            &xml,
            &xquery,
            "COMMIT",
        ],
    );
    db
}

/// Verifies: [EXTENSION] RULES.md D4174 D4175. The script makes each view,
/// routine, method, module, trigger, assertion, registered XML Schema and
/// XQuery module again, each after what it reads, a view over a view
/// after it and a function after the one it calls, its names without a
/// schema resolving where they did; the copy holds the same, and its
/// views and trigger work as the database's do, their check options and
/// the assertions' deferral as they were.
#[test]
fn every_text_is_made_again() {
    let db = texts();
    let copy = copied(&db, &BASE, "");
    same(&db, &copy, &[OWNER]);
    for defined in [
        "SELECT TABLE_NAME, CHECK_OPTION FROM INFORMATION_SCHEMA.VIEWS WHERE TABLE_SCHEMA = 'S' ORDER BY TABLE_NAME",
        "SELECT CONSTRAINT_NAME, IS_DEFERRABLE, INITIALLY_DEFERRED FROM INFORMATION_SCHEMA.ASSERTIONS ORDER BY CONSTRAINT_NAME",
    ] {
        let (was, is) = (rows(&db.session(OWNER), defined).unwrap(), rows(&copy.session(OWNER), defined).unwrap());
        assert_eq!(was, is, "{defined}");
    }
    for d in [&db, &copy] {
        run(d, &["INSERT INTO S.T VALUES (1, 1), (2, 0)", "COMMIT"]);
    }
    let read = "SELECT Q FROM S.V3";
    assert_eq!(rows(&copy.session(OWNER), read).unwrap(), vec!["4".to_owned()]);
    same(&db, &copy, &[OWNER]);
}

/// Verifies: [EXTENSION] RULES.md D4174. A text whose names were written
/// without a schema is made after a SET SCHEMA of the schema they
/// resolved in.
#[test]
fn texts_resolve_their_names_where_they_did() {
    let statements = texts_of(&texts(), "");
    let view = statements.iter().position(|s| s.starts_with("CREATE VIEW S.V1") || s.starts_with("CREATE VIEW \"S\".\"V1\""));
    let set = statements.iter().position(|s| s == "SET SCHEMA 'S'");
    assert!(set.is_some() && view.is_some() && set < view, "SET SCHEMA 'S' before V1: {statements:?}");
}

/// Verifies: [EXTENSION] RULES.md D4175. A routine whose specific name was
/// made for it, a function, a procedure and a module's function, is made
/// again of that specific name, and works as it did.
#[test]
fn made_specific_names_are_kept() {
    let db = owned();
    run(&db, &BASE);
    run(
        &db,
        &[
            "CREATE FUNCTION S.PLUS (X INTEGER) RETURNS INTEGER CONTAINS SQL RETURN X + 1",
            "CREATE PROCEDURE S.LOGGED (IN X INTEGER) MODIFIES SQL DATA INSERT INTO S.AUDIT (A) VALUES (S.PLUS(X))",
            "CREATE MODULE S.N FUNCTION TEN () RETURNS INTEGER CONTAINS SQL RETURN S.PLUS(9); END MODULE",
            "COMMIT",
        ],
    );
    let copy = copied(&db, &SPARED, "");
    let names = "SELECT SPECIFIC_SCHEMA, SPECIFIC_NAME, ROUTINE_NAME, ROUTINE_TYPE FROM INFORMATION_SCHEMA.ROUTINES \
                 WHERE ROUTINE_SCHEMA = 'S' AND ROUTINE_NAME IN ('PLUS', 'LOGGED', 'TEN') ORDER BY SPECIFIC_NAME";
    let (was, is) = (rows(&db.session(OWNER), names).unwrap(), rows(&copy.session(OWNER), names).unwrap());
    assert_eq!(was.len(), 3, "{was:?}");
    assert_eq!(was, is);
    for d in [&db, &copy] {
        run(d, &["CALL S.LOGGED (1)", "COMMIT"]);
        assert_eq!(rows(&d.session(OWNER), "SELECT A FROM S.AUDIT").unwrap(), vec!["2".to_owned()]);
    }
}

/// Verifies: [EXTENSION] RULES.md D4163 D4174. A trigger that writes an
/// audit table is made after the rows, so it fires on none of those
/// loaded and the audit table holds what it held; it fires on a row
/// inserted after, as it did.
#[test]
fn a_trigger_fires_on_no_loaded_row() {
    let db = owned();
    run(&db, &BASE);
    run(
        &db,
        &[
            "INSERT INTO S.T VALUES (1, 1)",
            "CREATE TRIGGER S.TR AFTER INSERT ON S.T REFERENCING NEW ROW AS N FOR EACH ROW INSERT INTO S.AUDIT (A) VALUES (N.A)",
            "INSERT INTO S.T VALUES (2, 2)",
            "COMMIT",
        ],
    );
    let script = script_rows(&db.session(OWNER), "WITH DATA");
    let trigger = script.iter().position(|r| r[1] == "TRIGGER").expect("the trigger is scripted");
    assert_eq!(script[trigger][0], "3", "the trigger is of the phase after the rows");
    let last_row = script.iter().rposition(|r| r[1] == "ROW");
    assert!(last_row.is_none_or(|row| row < trigger), "every row is loaded before the trigger is made");
    // The rows as the script loads them, the audit table's as they are.
    let loaded = ["INSERT INTO S.T VALUES (1, 1), (2, 2)", "INSERT INTO S.AUDIT VALUES (2)", "COMMIT"];
    let copy = copied(&db, &[BASE.as_slice(), loaded.as_slice()].concat(), "WITH DATA");
    same(&db, &copy, &[OWNER]);
    for d in [&db, &copy] {
        run(d, &["INSERT INTO S.T VALUES (3, 3)", "COMMIT"]);
    }
    same(&db, &copy, &[OWNER]);
}

/// Verifies: [EXTENSION] RULES.md D4164 D4174. With SCHEMA, the texts of
/// the schemas named alone are written.
#[test]
fn a_schema_filter_writes_its_texts_alone() {
    let db = texts();
    run(&db, &["CREATE SCHEMA R", "CREATE VIEW R.W AS SELECT A FROM S.T", "COMMIT"]);
    let only = texts_of(&db, "SCHEMA R");
    assert!(only.iter().any(|s| s.starts_with("CREATE VIEW R.W")), "{only:?}");
    assert!(!only.iter().any(|s| s.contains("V1")), "{only:?}");
}

/// Verifies: [EXTENSION] RULES.md D4175. A distance function, of a
/// specific name made for it and of one written, is made again of the
/// same specific name, and measures as it did.
#[test]
fn distance_functions_keep_their_specific_names() {
    let db = owned();
    run(&db, &BASE);
    let weighted = "CREATE VECTOR DISTANCE FUNCTION S.WEIGHTED (X VECTOR, Y VECTOR) RETURNS FLOAT64 DETERMINISTIC \
                    PROPERTIES (SYMMETRIC, NON_NEGATIVE) VALID FORMATS (FLOAT32) LANGUAGE SQL \
                    AS 'VECTOR_NORM(VECTOR_SUBTRACT(X, Y), ''NORM1'') * 2'";
    let named = weighted.replace("S.WEIGHTED", "S.NAMED").replace("RETURNS FLOAT64", "RETURNS FLOAT64 SPECIFIC NAMED_ONE");
    run(&db, &[weighted, &named, "COMMIT"]);
    let copy = copied(&db, &SPARED, "");
    let specifics = "SELECT SPECIFIC_SCHEMA, SPECIFIC_NAME, ROUTINE_NAME FROM INFORMATION_SCHEMA.ROUTINES \
                     WHERE ROUTINE_NAME IN ('WEIGHTED', 'NAMED') ORDER BY ROUTINE_NAME";
    let (was, is) = (rows(&db.session(OWNER), specifics).unwrap(), rows(&copy.session(OWNER), specifics).unwrap());
    assert_eq!(was.len(), 2, "{was:?}");
    assert_eq!(was, is);
    let measured = "VALUES VECTOR_DISTANCE(CAST('[1, 2]' AS VECTOR(2)), CAST('[4, 0]' AS VECTOR(2)), S.WEIGHTED)";
    assert_eq!(rows(&db.session(OWNER), measured).unwrap(), rows(&copy.session(OWNER), measured).unwrap());
}

/// Verifies: [EXTENSION] RULES.md D4174. A registered XML Schema whose
/// document holds line ends, which no character string literal holds, is
/// written as literals and line ends concatenated, and the copy keeps the
/// same document, as its own script shows.
#[test]
fn an_xml_schema_of_line_ends_is_made_again() {
    let db = owned();
    run(&db, &BASE);
    let line = "XMLCAST(XMLQUERY('codepoints-to-string(10)' RETURNING SEQUENCE BY REF EMPTY ON EMPTY) AS VARCHAR(1))";
    let sql = format!(
        "CREATE XML SCHEMA S.LINED AS '<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">' || {line} || \
         '<xs:element name=\"n\" type=\"xs:integer\"/>' || {line} || '</xs:schema>'"
    );
    run(&db, &[&sql, "COMMIT"]);
    let statements = texts_of(&db, "");
    assert!(statements.iter().any(|s| s.contains("codepoints-to-string(10)")), "{statements:?}");
    let copy = copied(&db, &BASE, "");
    same(&db, &copy, &[OWNER]);
    // The script writes the document, so the copy's is the same if its script's statement is.
    let registered = |d: &Database| texts_of(d, "").into_iter().filter(|s| s.starts_with("CREATE XML SCHEMA")).collect::<Vec<_>>();
    assert_eq!(registered(&db), registered(&copy));
}

/// What the typed views read, made in a database and its copy alike. A
/// referenceable table S.PEOPLE of S.PERSON, the types S.VLINK and its
/// subtype S.VLINK2 of attributes of REF(S.PERSON), and the tables the
/// views read, a typed table and its subtable.
const TYPED: [&str; 10] = [
    "CREATE SCHEMA S",
    "CREATE TYPE S.PERSON AS (K INTEGER, NAME CHARACTER VARYING(20)) NOT FINAL REF IS SYSTEM GENERATED",
    "CREATE TABLE S.PEOPLE OF S.PERSON (REF IS ID SYSTEM GENERATED, K WITH OPTIONS UNIQUE)",
    "CREATE TYPE S.VLINK AS (TARGET REF(S.PERSON), N INTEGER) NOT FINAL REF USING INTEGER",
    "CREATE TYPE S.VLINK2 UNDER S.VLINK AS (OTHER REF(S.PERSON)) NOT FINAL",
    "CREATE TYPE S.LROW AS (K INTEGER, TARGET REF(S.PERSON), N INTEGER) NOT FINAL REF IS SYSTEM GENERATED",
    "CREATE TYPE S.LROW2 UNDER S.LROW AS (OTHER REF(S.PERSON)) NOT FINAL",
    "CREATE TABLE S.LINKS OF S.LROW (REF IS LR SYSTEM GENERATED, K WITH OPTIONS UNIQUE)",
    "CREATE TABLE S.LINKS2 OF S.LROW2 UNDER S.LINKS",
    "COMMIT",
];

/// Verifies: [EXTENSION] RULES.md D4174, [ISO/IEC 9075-2:2023 §11.32
/// SR23u]. A referenceable view is made again of its type, its
/// self-referencing column and the scope of its column of a reference
/// type, and its subview of its superview and the scope of the column of
/// its type's own attribute alone, as the superview's is inherited.
#[test]
fn typed_views_and_their_scopes_are_made_again() {
    let db = owned();
    run(&db, &TYPED);
    run(
        &db,
        &[
            "CREATE VIEW S.VL OF S.VLINK (REF IS LID USER GENERATED, TARGET WITH OPTIONS SCOPE S.PEOPLE) \
             AS SELECT CAST(K AS REF(S.VLINK)), TARGET, N FROM ONLY (S.LINKS)",
            "CREATE VIEW S.VL2 OF S.VLINK2 UNDER S.VL (OTHER WITH OPTIONS SCOPE S.PEOPLE) \
             AS SELECT CAST(K AS REF(S.VLINK2)), TARGET, N, OTHER FROM ONLY (S.LINKS2)",
            "COMMIT",
        ],
    );
    let statements = texts_of(&db, "");
    let sub = statements.iter().find(|s| s.starts_with("CREATE VIEW S.VL2")).expect("the subview is scripted");
    assert!(sub.contains("UNDER S.VL (OTHER WITH OPTIONS SCOPE S.PEOPLE)") && !sub.contains("TARGET WITH"), "{sub}");
    let copy = copied(&db, &TYPED, "");
    same(&db, &copy, &[OWNER]);
}
