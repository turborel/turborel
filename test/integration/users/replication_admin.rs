//! \[EXTENSION\] REPLICATION_ADMIN, the predefined role whose holders change
//! the members of the group of replicas and move its primary, as the owner
//! does (RULES.md D2950 to D2959). Only the owner grants and revokes it, to
//! users alone. A holder runs ALTER DATABASE REPLICATION and nothing else
//! of the owner's, and a revoke refuses its next statement. A database kept
//! by no group refuses the statement past the check of its user, so these
//! tests tell a refusal of the user (SQLCODE -104) from any other.

use turborel::db::{Database, Session};
use turborel::error::Code;

use crate::common::{failure, rows};
use crate::roles::committed;

/// A members list the statement refuses for its form (SQLCODE -103) once
/// its user is let run it.
const MALFORMED: &str = "ALTER DATABASE REPLICATION MEMBERS '1=localhost'";

/// A database owned by OWNER, in which OPS holds REPLICATION_ADMIN, ADM
/// holds USER_ADMIN, and CAROL holds neither.
fn administered() -> Database {
    let db = Database::new();
    for user in ["OWNER", "OPS", "ADM", "CAROL"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    committed(&db, "OWNER", &["GRANT REPLICATION_ADMIN TO ops", "GRANT USER_ADMIN TO adm", "CREATE ROLE CLERK"]);
    db
}

/// The SQLCODE class and SQLSTATE of `sql`'s refusal in `s`, which is
/// rolled back so ALTER DATABASE may run next.
fn refusal(s: &Session, sql: &str) -> (Code, String) {
    let found = failure(s.run(sql));
    s.rollback().unwrap();
    found
}

/// The class of `sql`'s refusal in `s`, or none if it ran.
fn refused(s: &Session, sql: &str) -> Option<Code> {
    let found = s.run(sql).err().map(|e| e.code);
    s.rollback().unwrap();
    found
}

/// Verifies: [EXTENSION] RULES.md D2950, D2951. Only the owner grants and
/// revokes REPLICATION_ADMIN. A holder grants it to no one (-104, 0P000),
/// nor does a holder of USER_ADMIN, which grants it neither to the users
/// it makes. It is granted to users alone, not WITH ADMIN OPTION, not to
/// PUBLIC nor a role (-103). No one drops it or names a role or user so.
/// The grant is shown in APPLICABLE_ROLES as any role's, and
/// `holds_replication_admin` tells the holders.
#[test]
fn only_the_owner_grants_and_revokes_replication_admin() {
    let db = administered();
    let (o, ops, adm) = (db.session("OWNER"), db.session("OPS"), db.session("ADM"));
    let grantor = (Code::Privilege, "0P000".to_owned());
    assert_eq!(refusal(&ops, "GRANT REPLICATION_ADMIN TO carol"), grantor, "a holder escalates no user");
    assert_eq!(refusal(&adm, "GRANT REPLICATION_ADMIN TO carol"), grantor, "nor a holder of USER_ADMIN");
    assert_eq!(refusal(&ops, "REVOKE REPLICATION_ADMIN FROM ops CASCADE"), (Code::Privilege, "42000".to_owned()));
    for sql in [
        "GRANT REPLICATION_ADMIN TO carol WITH ADMIN OPTION",
        "GRANT REPLICATION_ADMIN TO PUBLIC",
        "GRANT REPLICATION_ADMIN TO clerk",
        "DROP ROLE REPLICATION_ADMIN CASCADE",
        "CREATE ROLE replication_admin",
        "CREATE USER replication_admin CERTIFICATE",
    ] {
        assert_eq!(refusal(&o, sql).0, Code::SyntaxRule, "{sql}");
    }
    let applicable = "SELECT GRANTEE, ROLE_NAME, IS_GRANTABLE FROM INFORMATION_SCHEMA.APPLICABLE_ROLES";
    assert_eq!(rows(&ops, applicable), Ok(vec!["OPS,REPLICATION_ADMIN,NO".to_owned()]));
    ops.rollback().unwrap();
    let holders = |db: &Database| ["OWNER", "OPS", "ADM", "CAROL"].map(|u| db.holds_replication_admin(u).unwrap());
    assert_eq!(holders(&db), [false, true, false, false], "the owner holds the power with no grant");
    committed(&db, "OWNER", &["GRANT REPLICATION_ADMIN TO carol", "REVOKE REPLICATION_ADMIN FROM ops CASCADE"]);
    assert_eq!(holders(&db), [false, false, false, true]);
}

/// Verifies: [EXTENSION] RULES.md D2952, D2953. The owner and a holder of
/// REPLICATION_ADMIN run ALTER DATABASE REPLICATION MEMBERS and PRIMARY TO,
/// refused past the check of their user, here as the members are malformed
/// (-103) or the database is kept by no group. A user holding neither, a
/// holder of USER_ADMIN among them, is refused as before (-104, 42000). A
/// holder runs no ALTER DATABASE OWNER TO, and no statement of the role in
/// a transaction (-917).
#[test]
fn a_holder_runs_alter_database_replication() {
    let db = administered();
    for user in ["OWNER", "OPS"] {
        let s = db.session(user);
        assert_eq!(refused(&s, MALFORMED), Some(Code::SyntaxRule), "{user}");
        let primary = refused(&s, "ALTER DATABASE REPLICATION PRIMARY TO 2");
        assert!(primary.is_some_and(|c| c != Code::Privilege), "{user}: {primary:?}");
    }
    for user in ["CAROL", "ADM"] {
        let s = db.session(user);
        assert_eq!(refusal(&s, MALFORMED), (Code::Privilege, "42000".to_owned()), "{user}");
        assert_eq!(refusal(&s, "ALTER DATABASE REPLICATION PRIMARY TO 2"), (Code::Privilege, "42000".to_owned()), "{user}");
    }
    let ops = db.session("OPS");
    assert_eq!(refused(&ops, "ALTER DATABASE OWNER TO ops"), Some(Code::Privilege), "the owner's alone");
    assert_eq!(refused(&ops, "ALTER USER carol CONNECTION LIMIT 1"), Some(Code::Privilege), "USER_ADMIN's");
    rows(&ops, "SELECT COUNT(*) FROM INFORMATION_SCHEMA.SCHEMATA").unwrap();
    assert_eq!(ops.run(MALFORMED).err().map(|e| e.code), Some(Code::TransactionState), "outside a transaction");
    ops.rollback().unwrap();
    assert_eq!(db.owner().unwrap().as_deref(), Some("OWNER"));
}

/// Verifies: [EXTENSION] RULES.md D2952. A holder's power is read from the
/// grants at each statement, not from its session's role. A revoke not yet
/// committed refuses nothing. Once committed, the holder's next statement
/// is refused (-104, 42000), though its session set REPLICATION_ADMIN as
/// its role. Granted again, its next statement runs.
#[test]
fn a_holder_revoked_mid_session_is_refused_from_its_next_statement() {
    let db = administered();
    let ops = db.session("OPS");
    ops.run("SET ROLE 'REPLICATION_ADMIN'").unwrap();
    assert_eq!(refused(&ops, MALFORMED), Some(Code::SyntaxRule));
    let o = db.session("OWNER");
    o.run("REVOKE REPLICATION_ADMIN FROM ops CASCADE").unwrap();
    assert_eq!(refused(&ops, MALFORMED), Some(Code::SyntaxRule), "not yet committed");
    o.commit().unwrap();
    assert_eq!(refusal(&ops, MALFORMED), (Code::Privilege, "42000".to_owned()), "its next statement");
    committed(&db, "OWNER", &["GRANT REPLICATION_ADMIN TO ops"]);
    assert_eq!(refused(&ops, MALFORMED), Some(Code::SyntaxRule), "granted again");
}
