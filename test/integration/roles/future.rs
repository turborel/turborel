//! \[EXTENSION\] RULES.md D3030 to D3038. GRANT and REVOKE on ALL or FUTURE
//! tables, views and sequence generators of a schema. They cover the
//! objects created after a grant, by whoever creates them, a grantee that
//! grants on in turn, a REVOKE that leaves what objects took, the
//! refusals, the Information Schema's view, and the grants kept as the
//! database opens again.

use turborel::db::Database;
use turborel::error::Code;
use turborel::log::FileLogOptions;

use crate::common::{Scratch, exec, failure, rows};
use crate::logs::{self, BuiltIn};
use crate::roles::{committed, direct, owned};

/// The SQLSTATE `sql`, run as `auth` and committed, completed with.
fn state(db: &Database, auth: &str, sql: &str) -> String {
    let s = db.session(auth);
    let state = s.run(sql).unwrap_or_else(|e| panic!("{sql}: {e}")).sqlstate().as_str().to_owned();
    s.commit().unwrap();
    state
}

/// Whether `auth` reads `table`.
fn reads(db: &Database, auth: &str, table: &str) -> bool {
    let s = db.session(auth);
    let read = rows(&s, &format!("SELECT * FROM {table}")).is_ok();
    s.rollback().unwrap();
    read
}

/// Verifies: [EXTENSION] RULES.md D3030, D3031, D3033. After A grants SELECT
/// and INSERT on its schema's future tables to C, each table created there
/// is C's to read and insert into with no further statement, and a table
/// there before is not. Future views take SELECT, and future sequence
/// generators USAGE. A table a member of the role that owns a schema
/// creates takes the role's grant too, by whoever creates it.
#[test]
fn objects_created_later_take_the_privileges() {
    let db = owned();
    committed(&db, "A", &["GRANT SELECT, INSERT ON FUTURE TABLES IN SCHEMA A TO C", "GRANT SELECT ON FUTURE VIEWS IN SCHEMA A TO C"]);
    committed(&db, "A", &["GRANT USAGE ON FUTURE SEQUENCES IN SCHEMA A TO C"]);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)", "CREATE VIEW V AS SELECT K FROM T", "CREATE SEQUENCE Q"]);
    assert!(!reads(&db, "C", "A.T"), "T was there before");
    assert!(reads(&db, "C", "A.U") && reads(&db, "C", "A.V"));
    committed(&db, "C", &["INSERT INTO A.U VALUES (NEXT VALUE FOR A.Q)"]);
    assert_eq!(exec(&db.session("C"), "DELETE FROM A.U"), Err(Code::Privilege), "DELETE was not granted");
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B", "GRANT R TO C"]);
    let b = db.session("B");
    b.run("SET ROLE 'R'").unwrap();
    direct(&b, "CREATE SCHEMA AUTHORIZATION R").unwrap();
    b.run("GRANT SELECT ON FUTURE TABLES IN SCHEMA R TO OWNER GRANTED BY CURRENT_ROLE").unwrap();
    b.commit().unwrap();
    let c = db.session("C");
    c.run("SET ROLE 'R'").unwrap();
    c.run("CREATE TABLE R.L (K INTEGER)").unwrap();
    c.commit().unwrap();
    assert!(reads(&db, "OWNER", "R.L"), "C created it, R granted it");
}

/// Verifies: [EXTENSION] RULES.md D3035. GRANT ON ALL TABLES grants on each
/// table the schema holds, and on none created later; REVOKE ON ALL
/// revokes on each. Where the grantor holds nothing, it warns (01007,
/// 01006).
#[test]
fn all_tables_are_those_there_now() {
    let db = owned();
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert_eq!(state(&db, "A", "GRANT SELECT ON ALL TABLES IN SCHEMA A TO B"), "00000");
    committed(&db, "A", &["CREATE TABLE W (K INTEGER)"]);
    assert_eq!((reads(&db, "B", "A.T"), reads(&db, "B", "A.U"), reads(&db, "B", "A.W")), (true, true, false));
    assert_eq!(state(&db, "C", "GRANT SELECT ON ALL TABLES IN SCHEMA A TO B"), "01007", "C holds nothing on them");
    assert_eq!(state(&db, "A", "REVOKE SELECT ON ALL TABLES IN SCHEMA A FROM B RESTRICT"), "01006", "none on W");
    assert_eq!((reads(&db, "B", "A.T"), reads(&db, "B", "A.U")), (false, false));
}

/// Verifies: [EXTENSION] RULES.md D3032, D3033, D3034. A grantee WITH GRANT
/// OPTION grants on in turn, so a table A creates is C's through B. A's
/// REVOKE from B, RESTRICT, is refused (2B000) as it abandons B's grant;
/// with CASCADE both go, the tables there stay readable to whom they
/// were granted, and a table created after is no one's.
#[test]
fn a_revoke_stops_future_objects_and_leaves_the_rest() {
    let db = owned();
    committed(&db, "A", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO B WITH GRANT OPTION"]);
    committed(&db, "B", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C"]);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "B", "A.U") && reads(&db, "C", "A.U"));
    let a = db.session("A");
    assert_eq!(failure(a.run("REVOKE SELECT ON FUTURE TABLES IN SCHEMA A FROM B RESTRICT")), (Code::SyntaxRule, "2B000".to_owned()));
    a.rollback().unwrap();
    assert_eq!(state(&db, "A", "REVOKE SELECT ON FUTURE TABLES IN SCHEMA A FROM B CASCADE"), "00000");
    let shown = rows(&db.session("A"), "SELECT COUNT(*) FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES").unwrap();
    assert_eq!(shown, ["0"], "both went");
    committed(&db, "A", &["CREATE TABLE W (K INTEGER)"]);
    assert!(reads(&db, "B", "A.U") && reads(&db, "C", "A.U"), "U keeps its grants");
    assert!(!reads(&db, "B", "A.W") && !reads(&db, "C", "A.W"));
    assert_eq!(state(&db, "A", "REVOKE SELECT ON FUTURE TABLES IN SCHEMA A FROM C RESTRICT"), "01006", "A granted C none");
}

/// Verifies: [EXTENSION] RULES.md D3033. A grantee's grant is made once
/// its own grant is, whatever order they were recorded in. B granted C
/// while it held the grant option from D, and then from A as well; with
/// D's grant revoked, B's to C is recorded before A's to B, and a table
/// created is C's all the same.
#[test]
fn a_grantee_grants_once_its_own_grant_is_made() {
    let db = owned();
    committed(&db, "A", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO OWNER WITH GRANT OPTION"]);
    committed(&db, "OWNER", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO B WITH GRANT OPTION"]);
    committed(&db, "B", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C"]);
    committed(&db, "A", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO B WITH GRANT OPTION"]);
    committed(&db, "A", &["REVOKE SELECT ON FUTURE TABLES IN SCHEMA A FROM OWNER CASCADE"]);
    let query = "SELECT GRANTOR, GRANTEE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES";
    assert_eq!(rows(&db.session("B"), query).unwrap(), ["B,C", "A,B"], "B's first");
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "C", "A.U"));
}

/// Verifies: [EXTENSION] RULES.md D3030, D3031, D3032. One who neither owns
/// the schema nor holds a future privilege there grants none (-104); one
/// holding it without grant option grants nothing and is warned (01007).
/// A column list, USAGE on tables, SELECT on sequences and a schema there
/// is not are refused (-103, the last 3F000).
#[test]
fn a_grant_on_future_objects_is_refused_where_it_cannot_be() {
    let db = owned();
    assert_eq!(exec(&db.session("B"), "GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C"), Err(Code::Privilege));
    committed(&db, "A", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO B"]);
    assert_eq!(state(&db, "B", "GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C"), "01007");
    let a = db.session("A");
    for bad in [
        "GRANT UPDATE (K) ON FUTURE TABLES IN SCHEMA A TO C",
        "GRANT USAGE ON FUTURE TABLES IN SCHEMA A TO C",
        "GRANT SELECT ON FUTURE SEQUENCES IN SCHEMA A TO C",
        "GRANT EXECUTE ON FUTURE TABLES IN SCHEMA A TO C",
    ] {
        assert_eq!(exec(&a, bad), Err(Code::SyntaxRule), "{bad}");
    }
    assert_eq!(failure(a.run("GRANT SELECT ON FUTURE TABLES IN SCHEMA NONE TO C")), (Code::SyntaxRule, "3F000".to_owned()));
    a.rollback().unwrap();
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "B", "A.U") && !reads(&db, "C", "A.U"), "B's grant was of nothing");
}

/// Verifies: [EXTENSION] RULES.md D3034, D3038. INFORMATION_SCHEMA.
/// FUTURE_PRIVILEGES shows a grant to its grantee and grantor and to no
/// one else. A role dropped takes the grants to and by it, and a schema
/// dropped takes its own.
#[test]
fn the_grants_are_shown_and_go_with_their_role_and_schema() {
    let db = owned();
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B"]);
    committed(&db, "A", &["GRANT SELECT, DELETE ON FUTURE TABLES IN SCHEMA A TO R WITH GRANT OPTION"]);
    committed(&db, "B", &["GRANT SELECT ON FUTURE VIEWS IN SCHEMA B TO PUBLIC"]);
    let query =
        "SELECT GRANTOR, GRANTEE, OBJECT_SCHEMA, OBJECT_TYPE, PRIVILEGE_TYPE, IS_GRANTABLE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES";
    let shown = |auth: &str| rows(&db.session(auth), query).unwrap();
    assert_eq!(shown("A"), ["A,R,A,TABLE,SELECT,YES", "A,R,A,TABLE,DELETE,YES", "B,PUBLIC,B,VIEW,SELECT,NO"]);
    assert_eq!(shown("C"), ["B,PUBLIC,B,VIEW,SELECT,NO"], "C sees PUBLIC's only");
    let b = db.session("B");
    b.run("SET ROLE 'R'").unwrap();
    b.run("GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C GRANTED BY CURRENT_ROLE").unwrap();
    b.commit().unwrap();
    assert_eq!(shown("C").len(), 2);
    committed(&db, "OWNER", &["DROP ROLE R CASCADE"]);
    assert_eq!(shown("A"), ["B,PUBLIC,B,VIEW,SELECT,NO"], "R's went");
    committed(&db, "B", &["DROP SCHEMA B CASCADE"]);
    assert_eq!(shown("A"), [""; 0], "B's went with it");
}

/// The database in `dir`, its log there.
fn open(dir: &std::path::Path) -> Database {
    logs::open_kept(&BuiltIn(FileLogOptions::default()), dir).0
}

/// Verifies: [EXTENSION] RULES.md D3036, D3037. Future privileges granted
/// before a checkpoint, and after it, hold after a crash, replayed from the
/// log, and after a checkpoint taken then, read from its image: a table
/// created each time is the grantees' with no further statement.
#[test]
fn future_privileges_hold_after_recovery() {
    let scratch = Scratch::new("future-privileges");
    let dir = scratch.path("db");
    let db = open(&dir);
    for user in ["OWNER", "B", "C"] {
        db.create_user(user, b"x").unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
    committed(&db, "A", &["GRANT SELECT ON FUTURE TABLES IN SCHEMA A TO C"]);
    db.checkpoint().unwrap();
    committed(&db, "A", &["GRANT INSERT ON FUTURE TABLES IN SCHEMA A TO B"]);
    drop(db);
    let db = open(&dir);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    committed(&db, "B", &["INSERT INTO A.U VALUES (1)"]);
    assert_eq!(rows(&db.session("C"), "SELECT K FROM A.U").unwrap(), ["1"], "replayed from the log");
    db.checkpoint().unwrap();
    db.close().unwrap();
    drop(db);
    let db = open(&dir);
    committed(&db, "A", &["CREATE TABLE W (K INTEGER)"]);
    committed(&db, "B", &["INSERT INTO A.W VALUES (2)"]);
    assert_eq!(rows(&db.session("C"), "SELECT K FROM A.W").unwrap(), ["2"], "read from the checkpoint");
}
