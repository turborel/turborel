//! \[EXTENSION\] RULES.md D3250 to D3258. GRANT and REVOKE on the future
//! tables, views and sequence generators of every schema, or of the
//! schemas one identifier owns, schemas created later among them. They
//! cover who grants them, the objects created after a grant in a schema
//! created after it, a REVOKE that leaves what objects took, the refusals,
//! the Information Schema's view, the database passed to another owner,
//! and the grants kept as the database opens again.

use turborel::db::Database;
use turborel::error::Code;
use turborel::log::FileLogOptions;

use crate::common::{Scratch, exec, failure, rows};
use crate::logs::{self, BuiltIn};
use crate::roles::{committed, owned};

/// Whether `auth` reads `table`.
fn reads(db: &Database, auth: &str, table: &str) -> bool {
    let s = db.session(auth);
    let read = rows(&s, &format!("SELECT * FROM {table}")).is_ok();
    s.rollback().unwrap();
    read
}

/// The privileges on future objects `auth` sees, each its grantor,
/// grantee, scope, schema or owner, kind, privilege and grant option.
fn shown(db: &Database, auth: &str) -> Vec<String> {
    let query = "SELECT GRANTOR, GRANTEE, SCHEMA_SCOPE, COALESCE(OBJECT_SCHEMA, SCHEMA_OWNER, '-'), OBJECT_TYPE, PRIVILEGE_TYPE, \
                 IS_GRANTABLE FROM INFORMATION_SCHEMA.FUTURE_PRIVILEGES";
    rows(&db.session(auth), query).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D3250, D3251, D3252, D3253. The
/// database's owner grants SELECT on every schema's future tables and
/// views and USAGE on their sequence generators to C. A table, view and
/// sequence generator then created in schema D, made after the grant, and
/// a table in A, are C's with no further statement; a table there before
/// is not, and a table of schema E's own definition is. Each is granted by
/// its schema's owner. FUTURE_PRIVILEGES shows the scope.
#[test]
fn every_schemas_future_objects_are_granted_in_schemas_made_later() {
    let db = owned();
    committed(&db, "OWNER", &["GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO C", "GRANT SELECT ON FUTURE VIEWS IN ALL SCHEMAS TO C"]);
    committed(&db, "OWNER", &["GRANT USAGE ON FUTURE SEQUENCES IN ALL SCHEMAS TO C"]);
    db.schema("CREATE SCHEMA AUTHORIZATION D").unwrap();
    committed(&db, "D", &["CREATE TABLE X (K INTEGER)", "CREATE VIEW V AS SELECT K FROM X", "CREATE SEQUENCE Q"]);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "C", "D.X") && reads(&db, "C", "D.V") && reads(&db, "C", "A.U"));
    assert!(!reads(&db, "C", "A.T"), "T was there before");
    db.schema("CREATE SCHEMA AUTHORIZATION E CREATE TABLE Y (K INTEGER)").unwrap();
    assert!(reads(&db, "C", "E.Y"), "an element of its schema's definition");
    let usage = "SELECT GRANTOR FROM INFORMATION_SCHEMA.USAGE_PRIVILEGES WHERE GRANTEE = 'C' AND OBJECT_NAME = 'Q'";
    assert_eq!(rows(&db.session("C"), usage).unwrap(), ["D"]);
    let grantors = "SELECT GRANTOR FROM INFORMATION_SCHEMA.TABLE_PRIVILEGES WHERE GRANTEE = 'C' AND TABLE_NAME = 'X'";
    assert_eq!(rows(&db.session("C"), grantors).unwrap(), ["D"], "granted by the schema's owner");
    assert_eq!(shown(&db, "C")[0], "OWNER,C,ALL SCHEMAS,-,TABLE,SELECT,NO");
}

/// Verifies: [EXTENSION] RULES.md D3250, D3251, D3252. A grant on the
/// future tables of the schemas B owns covers B's schema and one made for
/// B later, and no other. B grants on its own schemas' future views too,
/// and A, who owns none of them and holds nothing there, may not (-104).
#[test]
fn the_schemas_one_owns_take_its_grants_those_made_later_too() {
    let db = owned();
    committed(&db, "OWNER", &["GRANT SELECT, INSERT ON FUTURE TABLES IN SCHEMAS OWNED BY B TO C"]);
    committed(&db, "B", &["GRANT SELECT ON FUTURE VIEWS IN SCHEMAS OWNED BY B TO C"]);
    assert_eq!(exec(&db.session("A"), "GRANT SELECT ON FUTURE TABLES IN SCHEMAS OWNED BY B TO OWNER"), Err(Code::Privilege));
    db.schema("CREATE SCHEMA LATER AUTHORIZATION B").unwrap();
    committed(&db, "B", &["CREATE TABLE B.X (K INTEGER)", "CREATE TABLE LATER.Y (K INTEGER)", "CREATE VIEW B.V AS SELECT K FROM B.X"]);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "C", "B.X") && reads(&db, "C", "LATER.Y") && reads(&db, "C", "B.V"));
    committed(&db, "C", &["INSERT INTO LATER.Y VALUES (1)"]);
    assert!(!reads(&db, "C", "A.U"), "A's schema is not B's");
    assert_eq!(shown(&db, "C")[0], "OWNER,C,SCHEMAS OWNED BY,B,TABLE,SELECT,NO");
}

/// Verifies: [EXTENSION] RULES.md D3251, D3255. One who does not own the
/// database grants none on every schema's future objects (-104), nor
/// does a holder of USER_ADMIN. A grantee WITH GRANT OPTION grants on in
/// turn, so a table made later is C's through B. The owner's REVOKE from
/// B, RESTRICT, is refused (2B000) as it abandons B's grant; with CASCADE
/// both go, a table there keeps what it took, and one made after takes
/// nothing.
#[test]
fn a_revoke_of_every_schemas_grant_stops_new_objects_alone() {
    let db = owned();
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO C"]);
    assert_eq!(exec(&db.session("C"), "GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO B"), Err(Code::Privilege));
    committed(&db, "OWNER", &["GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO B WITH GRANT OPTION"]);
    committed(&db, "B", &["GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO C"]);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "B", "A.U") && reads(&db, "C", "A.U"));
    let owner = db.session("OWNER");
    let revoke = "REVOKE SELECT ON FUTURE TABLES IN ALL SCHEMAS FROM B";
    assert_eq!(failure(owner.run(&format!("{revoke} RESTRICT"))), (Code::SyntaxRule, "2B000".to_owned()));
    owner.rollback().unwrap();
    committed(&db, "OWNER", &[&format!("{revoke} CASCADE")]);
    assert_eq!(shown(&db, "OWNER"), [""; 0], "both went");
    committed(&db, "A", &["CREATE TABLE W (K INTEGER)"]);
    assert!(reads(&db, "B", "A.U") && reads(&db, "C", "A.U"), "U keeps its grants");
    assert!(!reads(&db, "B", "A.W") && !reads(&db, "C", "A.W"));
}

/// Verifies: [EXTENSION] RULES.md D3250, D3254, D3258. A scope must be
/// written whole (-102). The database passed to B keeps the owner's
/// grants on every schema, now B's, so a table made later is still C's. A
/// user whose schemas' future objects are granted on is not dropped until
/// they are revoked, and a role dropped takes the grants on its schemas.
#[test]
fn a_new_owner_keeps_the_grants_and_the_rest_settles() {
    let db = owned();
    let owner = db.session("OWNER");
    for bad in ["IN ALL SCHEMA", "IN SCHEMAS B", "IN SCHEMAS OWNED B", "IN SCHEMAS OWNED BY"] {
        assert_eq!(exec(&owner, &format!("GRANT SELECT ON FUTURE TABLES {bad} TO C")), Err(Code::Syntax), "{bad}");
    }
    owner.rollback().unwrap();
    committed(&db, "OWNER", &["GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO C"]);
    committed(&db, "OWNER", &["ALTER DATABASE OWNER TO B"]);
    committed(&db, "A", &["CREATE TABLE U (K INTEGER)"]);
    assert!(reads(&db, "C", "A.U"));
    assert_eq!(shown(&db, "C"), ["B,C,ALL SCHEMAS,-,TABLE,SELECT,NO"], "B's now");
    committed(&db, "B", &["GRANT SELECT ON FUTURE TABLES IN SCHEMAS OWNED BY C TO OWNER", "CREATE ROLE R"]);
    let refused = db.drop_user("C").unwrap_err();
    assert!(refused.msg.contains("revoke them first"), "{}", refused.msg);
    committed(&db, "B", &["REVOKE SELECT ON FUTURE TABLES IN SCHEMAS OWNED BY C FROM OWNER RESTRICT"]);
    db.drop_user("C").unwrap();
    committed(&db, "B", &["GRANT SELECT ON FUTURE TABLES IN SCHEMAS OWNED BY R TO OWNER", "DROP ROLE R CASCADE"]);
    assert_eq!(shown(&db, "B").len(), 1, "R's went");
}

/// The database in `dir`, its log there.
fn open(dir: &std::path::Path) -> Database {
    logs::open_kept(&BuiltIn(FileLogOptions::default()), dir).0
}

/// Verifies: [EXTENSION] RULES.md D3256, D3257. Grants on every schema's
/// future objects made before a checkpoint, and after it, hold after a
/// crash, replayed from the log, and after a checkpoint taken then, read
/// from its image: a table created each time in a schema made after the
/// grants is the grantees' with no further statement.
#[test]
fn every_schemas_grants_hold_after_recovery() {
    let scratch = Scratch::new("wide-future-privileges");
    let dir = scratch.path("db");
    let db = open(&dir);
    for user in ["OWNER", "B", "C"] {
        db.create_user(user, b"x").unwrap();
    }
    committed(&db, "OWNER", &["GRANT SELECT ON FUTURE TABLES IN ALL SCHEMAS TO C"]);
    db.checkpoint().unwrap();
    committed(&db, "OWNER", &["GRANT INSERT ON FUTURE TABLES IN SCHEMAS OWNED BY D TO B"]);
    drop(db);
    let db = open(&dir);
    db.schema("CREATE SCHEMA AUTHORIZATION D").unwrap();
    committed(&db, "D", &["CREATE TABLE U (K INTEGER)"]);
    committed(&db, "B", &["INSERT INTO D.U VALUES (1)"]);
    assert_eq!(rows(&db.session("C"), "SELECT K FROM D.U").unwrap(), ["1"], "replayed from the log");
    db.checkpoint().unwrap();
    db.close().unwrap();
    drop(db);
    let db = open(&dir);
    db.schema("CREATE SCHEMA LATER AUTHORIZATION D").unwrap();
    committed(&db, "D", &["CREATE TABLE LATER.W (K INTEGER)"]);
    committed(&db, "B", &["INSERT INTO LATER.W VALUES (2)"]);
    assert_eq!(rows(&db.session("C"), "SELECT K FROM LATER.W").unwrap(), ["2"], "read from the checkpoint");
}
