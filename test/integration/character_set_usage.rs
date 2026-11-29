//! USAGE on the character set SQL_TEXT [ISO/IEC 9075-2:2023 §12.2, §12.3,
//! §12.6, §12.7; RULES.md D1445]: granted, shown in USAGE_PRIVILEGES,
//! revoked with RESTRICT and CASCADE, dropped with a role, and kept as the
//! database is opened again.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::Code;

use crate::common::{Scratch, after_crash, rows};
use crate::roles::{committed, owned};

/// The grants of USAGE on SQL_TEXT `auth` sees, each its grantor, grantee,
/// schema and grant option, by grantor and grantee.
fn shown(db: &Database, auth: &str) -> Vec<String> {
    let sql = "SELECT GRANTOR, GRANTEE, OBJECT_SCHEMA, IS_GRANTABLE FROM INFORMATION_SCHEMA.USAGE_PRIVILEGES \
               WHERE OBJECT_TYPE = 'CHARACTER SET' ORDER BY GRANTOR, GRANTEE";
    let s = db.session(auth);
    let seen = rows(&s, sql).unwrap();
    s.rollback().unwrap();
    seen.into_iter().map(|r| r.split(',').map(str::trim_end).collect::<Vec<_>>().join("|")).collect()
}

/// The code `sql` fails with as `auth`, its transaction rolled back.
fn failed(db: &Database, auth: &str, sql: &str) -> Option<Code> {
    let s = db.session(auth);
    let code = s.run(sql).err().map(|e| e.code);
    s.rollback().unwrap();
    code
}

/// `owned`, with B granted USAGE on SQL_TEXT by A WITH GRANT OPTION, and
/// PUBLIC by A through ALL PRIVILEGES, of the name of INFORMATION_SCHEMA;
/// and C by B.
fn granted() -> Database {
    let db = owned();
    committed(
        &db,
        "A",
        &[
            "GRANT USAGE ON CHARACTER SET SQL_TEXT TO B WITH GRANT OPTION",
            "GRANT ALL PRIVILEGES ON CHARACTER SET INFORMATION_SCHEMA.SQL_TEXT TO PUBLIC",
        ],
    );
    committed(&db, "B", &["GRANT USAGE ON CHARACTER SET SQL_TEXT TO C"]);
    db
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.2 AR1, GR3, GR7, §12.3 SR4a] RULES.md
/// D1445: USAGE on SQL_TEXT, which PUBLIC holds WITH GRANT OPTION of
/// "_SYSTEM" [ISO/IEC 9075:1992 §10.4 SR2], is granted by any user, alone
/// or of INFORMATION_SCHEMA, WITH GRANT OPTION or not, to a user or PUBLIC,
/// and shown in USAGE_PRIVILEGES to its grantor and grantee; a grant made
/// again WITH GRANT OPTION adds it; another privilege on it is SQLCODE
/// -103.
#[test]
fn usage_on_sql_text_is_granted_and_shown_12_2() {
    let db = granted();
    let public = "_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES";
    assert_eq!(shown(&db, "B"), ["A|B|INFORMATION_SCHEMA|YES", "A|PUBLIC|INFORMATION_SCHEMA|NO", "B|C|INFORMATION_SCHEMA|NO", public]);
    assert_eq!(shown(&db, "C"), ["A|PUBLIC|INFORMATION_SCHEMA|NO", "B|C|INFORMATION_SCHEMA|NO", public], "not A's grant to B");
    committed(&db, "B", &["GRANT USAGE ON CHARACTER SET SQL_TEXT TO C WITH GRANT OPTION"]);
    assert_eq!(shown(&db, "C"), ["A|PUBLIC|INFORMATION_SCHEMA|NO", "B|C|INFORMATION_SCHEMA|YES", public], "the option added");
    committed(&db, "C", &["GRANT USAGE ON CHARACTER SET SQL_TEXT TO OWNER"]);
    assert_eq!(failed(&db, "A", "GRANT SELECT ON CHARACTER SET SQL_TEXT TO B"), Some(Code::SyntaxRule));
    assert_eq!(failed(&db, "A", "GRANT USAGE, DELETE ON CHARACTER SET SQL_TEXT TO B"), Some(Code::SyntaxRule));
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.7 GR1a, GR9a, GR12q, GR12s, GR12ai]
/// RULES.md D1445: REVOKE GRANT OPTION FOR leaves the grant, not grantable;
/// REVOKE takes it, with RESTRICT and with CASCADE alike, as no grant is
/// abandoned, B holding USAGE grantably still by PUBLIC's, so B's grant to
/// C stands and B grants again; a grant the revoker did not make, PUBLIC's
/// of "_SYSTEM" among them, is not revoked (SQLSTATE 01006); HIERARCHY
/// OPTION FOR, of SELECT alone [SR1b], and another privilege are SQLCODE
/// -103.
#[test]
fn usage_on_sql_text_is_revoked_12_7() {
    let db = granted();
    let a = db.session("A");
    assert_eq!(a.run("REVOKE GRANT OPTION FOR USAGE ON CHARACTER SET SQL_TEXT FROM B RESTRICT").unwrap().sqlstate().as_str(), "00000");
    a.commit().unwrap();
    let public = "_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES";
    assert_eq!(shown(&db, "B"), ["A|B|INFORMATION_SCHEMA|NO", "A|PUBLIC|INFORMATION_SCHEMA|NO", "B|C|INFORMATION_SCHEMA|NO", public]);
    a.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM B RESTRICT").unwrap();
    a.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM PUBLIC CASCADE").unwrap();
    a.commit().unwrap();
    assert_eq!(shown(&db, "B"), ["B|C|INFORMATION_SCHEMA|NO", public], "B's grant stands");
    committed(&db, "B", &["GRANT USAGE ON CHARACTER SET SQL_TEXT TO OWNER WITH GRANT OPTION"]);
    assert_eq!(a.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM B, C CASCADE").unwrap().sqlstate().as_str(), "01006");
    a.rollback().unwrap();
    let c = db.session("C");
    assert_eq!(c.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM PUBLIC RESTRICT").unwrap().sqlstate().as_str(), "01006");
    c.commit().unwrap();
    assert_eq!(shown(&db, "C"), ["B|C|INFORMATION_SCHEMA|NO", public], "PUBLIC's stays");
    assert_eq!(failed(&db, "B", "REVOKE HIERARCHY OPTION FOR USAGE ON CHARACTER SET SQL_TEXT FROM C CASCADE"), Some(Code::SyntaxRule));
    assert_eq!(failed(&db, "B", "REVOKE SELECT ON CHARACTER SET SQL_TEXT FROM C CASCADE"), Some(Code::SyntaxRule));
    assert_eq!(shown(&db, "C"), ["B|C|INFORMATION_SCHEMA|NO", public], "each refused, none changed");
}

/// Verifies: [ISO/IEC 9075-2:2023 §12.6 GR, NOTE 652, §12.8] RULES.md
/// D1445: USAGE on SQL_TEXT granted to a role and by it, GRANTED BY
/// CURRENT_ROLE, is shown with the role's name; the role is dropped only
/// with CASCADE then, and both grants go with it.
#[test]
fn a_roles_grants_on_sql_text_go_with_it_12_6() {
    let db = owned();
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B", "GRANT USAGE ON CHARACTER SET SQL_TEXT TO R"]);
    let b = db.session("B");
    b.run("SET ROLE 'R'").unwrap();
    b.run("GRANT USAGE ON CHARACTER SET SQL_TEXT TO C GRANTED BY CURRENT_ROLE").unwrap();
    b.commit().unwrap();
    assert_eq!(shown(&db, "C"), ["R|C|INFORMATION_SCHEMA|NO", "_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES"]);
    assert_eq!(failed(&db, "OWNER", "DROP ROLE R RESTRICT"), Some(Code::SyntaxRule), "R granted C USAGE");
    committed(&db, "OWNER", &["DROP ROLE R CASCADE"]);
    assert_eq!(shown(&db, "C"), ["_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES"]);
    assert_eq!(shown(&db, "OWNER"), ["_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES"], "OWNER's grant to R gone too");
}

/// Verifies: [DESIGN] RULES.md D25, D1445: grants and revokes of USAGE on
/// SQL_TEXT committed survive reopening, after a close, whose checkpoint's
/// image holds them, and from the log alone after a failure; one left
/// uncommitted at the failure is not made.
#[test]
fn grants_on_sql_text_survive_reopening() {
    for closed in [true, false] {
        let scratch = Scratch::new(if closed { "charset-usage-closed" } else { "charset-usage-failed" });
        let (fs, dir): (Arc<dyn FileSystem>, _) = (Arc::new(OsFileSystem), scratch.path("db"));
        let crashed = Database::new();
        crashed.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
        crashed.schema("CREATE SCHEMA AUTHORIZATION A").unwrap();
        let a = crashed.session("A");
        a.run("GRANT USAGE ON CHARACTER SET SQL_TEXT TO B WITH GRANT OPTION").unwrap();
        a.run("GRANT USAGE ON CHARACTER SET SQL_TEXT TO C").unwrap();
        a.commit().unwrap();
        a.run("REVOKE GRANT OPTION FOR USAGE ON CHARACTER SET SQL_TEXT FROM B CASCADE").unwrap();
        a.commit().unwrap();
        if closed {
            crashed.close().unwrap();
        } else {
            // Open at the failure, so not committed.
            a.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM C CASCADE").unwrap();
        }
        let db = Database::new();
        db.open_files(&if closed { Arc::clone(&fs) } else { after_crash() }, &dir, &OpenOptions::default()).unwrap();
        let public = "_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES";
        assert_eq!(shown(&db, "A"), ["A|B|INFORMATION_SCHEMA|NO", "A|C|INFORMATION_SCHEMA|NO", public]);
        db.close().unwrap();
        drop((db, a, crashed));
    }
}

/// Verifies: [ISO/IEC 9075:1992 §10.3 SR1] RULES.md D1445: a session
/// holding a declared local temporary table grants and revokes USAGE on
/// SQL_TEXT, which is no table, as it does without one. A regression test
/// (R-TEST-7): a GRANT or REVOKE of any object was looked up as a table
/// while one was declared, so this was refused (SQLCODE -103).
#[test]
fn a_declared_table_leaves_other_grants_alone() {
    let db = owned();
    let b = db.session("B");
    b.run("DECLARE LOCAL TEMPORARY TABLE MODULE.W (K INTEGER)").unwrap();
    b.run("GRANT USAGE ON CHARACTER SET SQL_TEXT TO C").unwrap();
    b.run("REVOKE USAGE ON CHARACTER SET SQL_TEXT FROM C RESTRICT").unwrap();
    b.run("GRANT USAGE ON CHARACTER SET SQL_TEXT TO C").unwrap();
    b.commit().unwrap();
    assert_eq!(shown(&db, "C"), ["B|C|INFORMATION_SCHEMA|NO", "_SYSTEM|PUBLIC|INFORMATION_SCHEMA|YES"]);
}
