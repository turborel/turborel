//! USAGE on the character set SQL_TEXT [ISO/IEC 9075-2:2023 §10.5 SR2,
//! §12.2, §12.3, §12.7; RULES.md D1445]: PUBLIC's alone, not grantable, so
//! a GRANT grants nothing and a REVOKE revokes nothing, each with a
//! warning.

use turborel::db::Database;
use turborel::error::Code;

use crate::common::rows;
use crate::roles::{committed, owned};

/// The usage privileges on SQL_TEXT `auth` sees, each its grantor, grantee,
/// schema and grant option, by grantor and grantee.
fn shown(db: &Database, auth: &str) -> Vec<String> {
    let sql = "SELECT GRANTOR, GRANTEE, OBJECT_SCHEMA, IS_GRANTABLE FROM INFORMATION_SCHEMA.USAGE_PRIVILEGES \
               WHERE OBJECT_TYPE = 'CHARACTER SET' ORDER BY GRANTOR, GRANTEE";
    let s = db.session(auth);
    let seen = rows(&s, sql).unwrap();
    s.rollback().unwrap();
    seen.into_iter().map(|r| r.split(',').map(str::trim_end).collect::<Vec<_>>().join("|")).collect()
}

/// The SQLSTATE `sql` completes with as `auth`, committed.
fn state(db: &Database, auth: &str, sql: &str) -> String {
    let s = db.session(auth);
    let state = s.run(sql).unwrap_or_else(|e| panic!("{sql}: {e}")).sqlstate().as_str().to_owned();
    s.commit().unwrap();
    state
}

/// The code `sql` fails with as `auth`, its transaction rolled back.
fn failed(db: &Database, auth: &str, sql: &str) -> Option<Code> {
    let s = db.session(auth);
    let code = s.run(sql).err().map(|e| e.code);
    s.rollback().unwrap();
    code
}

/// PUBLIC's privilege, the only one there is.
const PUBLIC: &str = "_SYSTEM|PUBLIC|INFORMATION_SCHEMA|NO";

/// Verifies: [ISO/IEC 9075-2:2023 §10.5 SR2, §12.2 AR1, GR9, GR10, §12.3
/// SR4a] RULES.md D1445: USAGE on SQL_TEXT granted by any user, the
/// database's owner among them, alone or of INFORMATION_SCHEMA, WITH GRANT
/// OPTION or not, through ALL PRIVILEGES, to a user or PUBLIC, grants
/// nothing (SQLSTATE 01007), as no one holds it grantably; USAGE_PRIVILEGES
/// shows PUBLIC's alone, not grantable; another privilege on it is SQLCODE
/// -103.
#[test]
fn usage_on_sql_text_is_not_granted_12_2() {
    let db = owned();
    for (auth, sql) in [
        ("A", "GRANT USAGE ON CHARACTER SET SQL_TEXT TO B"),
        ("A", "GRANT USAGE ON CHARACTER SET SQL_TEXT TO B WITH GRANT OPTION"),
        ("B", "GRANT ALL PRIVILEGES ON CHARACTER SET INFORMATION_SCHEMA.SQL_TEXT TO PUBLIC"),
        ("OWNER", "GRANT USAGE ON CHARACTER SET SQL_TEXT TO B, C WITH GRANT OPTION"),
    ] {
        assert_eq!(state(&db, auth, sql), "01007", "{sql}");
    }
    assert_eq!(shown(&db, "B"), [PUBLIC]);
    assert_eq!(shown(&db, "OWNER"), [PUBLIC]);
    assert_eq!(failed(&db, "A", "GRANT SELECT ON CHARACTER SET SQL_TEXT TO B"), Some(Code::SyntaxRule));
    assert_eq!(failed(&db, "A", "GRANT USAGE, DELETE ON CHARACTER SET SQL_TEXT TO B"), Some(Code::SyntaxRule));
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.7 SR1b, GR12ai] RULES.md D1445:
/// REVOKE USAGE on SQL_TEXT, with or without GRANT OPTION FOR, RESTRICT or
/// CASCADE, from a user or PUBLIC, revokes nothing (SQLSTATE 01006), as the
/// only grant of it is "_SYSTEM"'s; HIERARCHY OPTION FOR, of SELECT alone,
/// and another privilege are SQLCODE -103.
#[test]
fn usage_on_sql_text_is_not_revoked_12_7() {
    let db = owned();
    for (auth, sql) in [
        ("A", "REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM B RESTRICT"),
        ("A", "REVOKE GRANT OPTION FOR USAGE ON CHARACTER SET SQL_TEXT FROM B CASCADE"),
        ("C", "REVOKE ALL PRIVILEGES ON CHARACTER SET INFORMATION_SCHEMA.SQL_TEXT FROM PUBLIC CASCADE"),
        ("OWNER", "REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM PUBLIC RESTRICT"),
    ] {
        assert_eq!(state(&db, auth, sql), "01006", "{sql}");
    }
    assert_eq!(shown(&db, "C"), [PUBLIC], "PUBLIC's stays");
    assert_eq!(failed(&db, "B", "REVOKE HIERARCHY OPTION FOR USAGE ON CHARACTER SET SQL_TEXT FROM C CASCADE"), Some(Code::SyntaxRule));
    assert_eq!(failed(&db, "B", "REVOKE SELECT ON CHARACTER SET SQL_TEXT FROM C CASCADE"), Some(Code::SyntaxRule));
}

/// Verifies: [ISO/IEC 9075-2:2023 §11.1 GR1e] RULES.md D1445: a schema
/// definition that grants USAGE on SQL_TEXT is made, its grant making
/// nothing.
#[test]
fn a_schema_grants_usage_on_sql_text() {
    let db = owned();
    db.schema("CREATE SCHEMA AUTHORIZATION D CREATE TABLE T (K INTEGER) GRANT USAGE ON CHARACTER SET SQL_TEXT TO B").unwrap();
    assert_eq!(shown(&db, "B"), [PUBLIC]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.2, §12.7] RULES.md D1445: a session
/// holding a declared local temporary table grants and revokes USAGE on a
/// sequence, and on SQL_TEXT, which are no tables, as it does without one.
/// A regression test (R-TEST-7): a GRANT or REVOKE of any object was looked
/// up as a table while one was declared, so these were refused.
#[test]
fn a_declared_table_leaves_other_grants_alone() {
    let db = owned();
    committed(&db, "B", &["CREATE SEQUENCE Q"]);
    let b = db.session("B");
    b.run("DECLARE LOCAL TEMPORARY TABLE MODULE.W (K INTEGER)").unwrap();
    b.run("GRANT USAGE ON SEQUENCE Q TO C").unwrap();
    b.run("REVOKE USAGE ON SEQUENCE Q FROM C RESTRICT").unwrap();
    b.run("GRANT USAGE ON SEQUENCE Q TO C").unwrap();
    assert_eq!(b.run("GRANT USAGE ON CHARACTER SET SQL_TEXT TO C").unwrap().sqlstate().as_str(), "01007");
    assert_eq!(b.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM C RESTRICT").unwrap().sqlstate().as_str(), "01006");
    b.commit().unwrap();
    let c = db.session("C");
    let held = "SELECT GRANTOR, GRANTEE FROM INFORMATION_SCHEMA.USAGE_PRIVILEGES WHERE OBJECT_NAME = 'Q'";
    assert_eq!(rows(&c, held).unwrap(), ["B,C"], "C holds USAGE on Q");
    c.rollback().unwrap();
}
