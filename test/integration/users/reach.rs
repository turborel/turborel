//! \[EXTENSION\] The users a holder of USER_ADMIN does not reach for what
//! they hold (RULES.md D3060, D3061, D3065, D3066). A holder alters and
//! drops no user that holds BACKUP or MONITOR, nor one that holds a role,
//! the right to create roles, a schema or a privilege it does not hold
//! itself, and does not see its row. The owner's statements of such a user
//! go on.

use turborel::db::{Database, Session};
use turborel::error::Code;

use super::Reversed;
use crate::common::{failure, rows};
use crate::roles::committed;

/// A database owned by OWNER, which makes verifiers by `Reversed`. ADM
/// holds USER_ADMIN, and DAN, ERIN and FRED are users it would manage.
/// Schema A holds table T and domain D. Role CLERK is granted to ADM WITH
/// ADMIN OPTION, and role AUDIT to no one.
fn reaching() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Reversed)).unwrap();
    for user in ["OWNER", "ADM", "DAN", "ERIN", "FRED"] {
        db.create_user(user, format!("{user}:x").as_bytes()).unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, V INTEGER) CREATE DOMAIN D AS INTEGER").unwrap();
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm", "CREATE ROLE CLERK", "GRANT CLERK TO adm WITH ADMIN OPTION", "CREATE ROLE AUDIT"]);
    db
}

/// The refusal of a user a holder does not manage or reach.
fn not_managed() -> (Code, String) {
    (Code::Privilege, "42T01".to_owned())
}

/// The SQLCODE class and SQLSTATE of `sql`'s refusal in `s`, rolled back
/// so a user statement may run next, or none if it ran.
fn refused(s: &Session, sql: &str) -> Option<(Code, String)> {
    let ran = s.run(sql);
    s.rollback().unwrap();
    ran.is_err().then(|| failure(ran))
}

/// Whether ADM's ALTER USER, of a limit, and DROP USER of `user` are each
/// refused with 42T01, and ADM does not see `user` in USERS unless, a
/// holder of MONITOR, it sees every user, the owner too (RULES.md D3524).
fn out_of_reach(db: &Database, user: &str) -> bool {
    let a = db.session("ADM");
    let altered = refused(&a, &format!("ALTER USER {user} CONNECTION LIMIT 1"));
    let dropped = refused(&a, &format!("DROP USER {user}"));
    let seen = |name: &str| rows(&a, &format!("SELECT 1 FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = '{name}'")).unwrap().len();
    let seen_as_the_owner = seen(user) == seen("OWNER");
    a.commit().unwrap();
    altered == Some(not_managed()) && dropped == Some(not_managed()) && seen_as_the_owner && db.is_user(user).unwrap()
}

/// Whether ADM alters `user`'s limit, and sees it in USERS.
fn reached(db: &Database, user: &str) -> bool {
    let a = db.session("ADM");
    let altered = refused(&a, &format!("ALTER USER {user} CONNECTION LIMIT 1")).is_none();
    let seen = rows(&a, &format!("SELECT 1 FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = '{user}'")).unwrap();
    a.commit().unwrap();
    altered && seen.len() == 1
}

/// Makes `role`, BACKUP or MONITOR, the owner's role, unless the database
/// has it already, and grants it to `to`.
fn well_known(db: &Database, role: &str, to: &str) {
    let o = db.session("OWNER");
    if o.run(&format!("CREATE ROLE {role}")).is_ok() {
        o.commit().unwrap();
    } else {
        o.rollback().unwrap();
    }
    committed(db, "OWNER", &[&format!("GRANT {role} TO {to}")]);
}

/// Verifies: [EXTENSION] RULES.md D3061, D3065, D3524. A user granted BACKUP, and
/// one granted MONITOR, are out of a holder's reach, though the holder
/// holds the role too: ALTER USER, ALTER USER ... PASSWORD and SIGN IN BY,
/// and DROP USER are refused (-104, 42T01) and nothing changed. The
/// holder, a holder of MONITOR too, sees their rows as it sees every
/// user's (D3524). The owner alters both, and once it
/// revokes BACKUP the holder reaches that user again. A user that holds
/// neither is reached.
#[test]
fn a_holder_reaches_no_user_that_holds_backup_or_monitor() {
    let db = reaching();
    well_known(&db, "BACKUP", "dan");
    well_known(&db, "MONITOR", "erin");
    committed(&db, "OWNER", &["GRANT MONITOR TO adm"]);
    assert!(out_of_reach(&db, "DAN") && out_of_reach(&db, "ERIN"), "BACKUP's and MONITOR's");
    let (a, way) = (db.session("ADM"), db.sign_in("ERIN").unwrap());
    for sql in ["ALTER USER dan PASSWORD 'p'", "ALTER USER erin SIGN IN BY CERTIFICATE", "ALTER USER dan NO DEFAULT ROLE"] {
        assert_eq!(refused(&a, sql), Some(not_managed()), "{sql}");
    }
    assert_eq!((db.verifier("DAN").unwrap(), db.sign_in("ERIN").unwrap()), (Some(b"DAN:x".to_vec()), way));
    let o = db.session("OWNER");
    o.run("ALTER USER dan PASSWORD 'p'").unwrap();
    o.run("ALTER USER erin CONNECTION LIMIT 2").unwrap();
    assert_eq!((db.verifier("DAN").unwrap(), db.user_limits("ERIN").unwrap().connections), (Some(b"DAN:p".to_vec()), Some(2)));
    committed(&db, "OWNER", &["REVOKE BACKUP FROM dan CASCADE"]);
    assert!(reached(&db, "DAN") && reached(&db, "FRED"), "BACKUP revoked, and neither held");
    committed(&db, "OWNER", &["GRANT OPERATOR TO fred"]);
    assert!(out_of_reach(&db, "FRED"), "OPERATOR's, as a holder of USER_ADMIN manages none");
}

/// Verifies: [EXTENSION] RULES.md D3001, D3067. A holder grants MONITOR and
/// BACKUP to users it manages, which puts them out of its reach, and still
/// revokes what it gave, so they are in reach again. It grants neither to a
/// user the owner protects (-104, 42T01). MC/DC pairs of the grantee: MONITOR
/// left out of reach for the revoke against counted for ALTER USER (both of
/// DAN), and protected against not (FRED against ERIN).
#[test]
fn a_holder_takes_back_the_monitor_and_backup_it_gave() {
    let db = reaching();
    committed(&db, "ADM", &["GRANT MONITOR TO dan", "GRANT BACKUP TO erin"]);
    assert!(out_of_reach(&db, "DAN") && out_of_reach(&db, "ERIN"), "granted by the holder");
    committed(&db, "ADM", &["REVOKE MONITOR FROM dan CASCADE", "REVOKE BACKUP FROM erin CASCADE"]);
    assert!(reached(&db, "DAN") && reached(&db, "ERIN"), "revoked by the holder");
    db.set_protected("FRED", true).unwrap();
    assert_eq!(refused(&db.session("ADM"), "GRANT MONITOR TO fred"), Some(not_managed()), "protected");
}

/// Verifies: [EXTENSION] RULES.md D3060, D3065; [ISO/IEC 9075-2:2023
/// §4.42.4]. A user granted a role the holder does not hold, directly or
/// through a role granted it, is out of reach (-104, 42T01). Once the role
/// is granted to the holder, or to PUBLIC, the holder reaches it. A role
/// both hold, as CLERK the holder grants, leaves it in reach. A predefined
/// role the holder lacks, REPLICATION_ADMIN, puts a user out of reach as
/// any role does (RULES.md D3066). MC/DC pairs
/// of the role: held by the holder against not (both granted the user),
/// and granted the user against not (both lacking in the holder).
#[test]
fn a_holder_reaches_no_user_granted_a_role_it_lacks() {
    let db = reaching();
    committed(&db, "OWNER", &["GRANT AUDIT TO dan", "CREATE ROLE CHIEF", "GRANT AUDIT TO CHIEF", "GRANT CHIEF TO erin"]);
    committed(&db, "ADM", &["GRANT CLERK TO fred"]);
    assert!(out_of_reach(&db, "DAN") && out_of_reach(&db, "ERIN"), "AUDIT granted, and AUDIT and CHIEF through CHIEF");
    assert!(reached(&db, "FRED"), "CLERK, which ADM holds");
    committed(&db, "OWNER", &["GRANT AUDIT TO adm"]);
    assert!(reached(&db, "DAN") && out_of_reach(&db, "ERIN"), "AUDIT held now, not CHIEF");
    committed(&db, "OWNER", &["GRANT CHIEF TO PUBLIC"]);
    assert!(reached(&db, "ERIN"), "CHIEF granted to PUBLIC, so ADM holds it too");
    committed(&db, "OWNER", &["GRANT REPLICATION_ADMIN TO fred"]);
    assert!(out_of_reach(&db, "FRED"), "REPLICATION_ADMIN, a predefined role ADM lacks");
}

/// Verifies: [EXTENSION] RULES.md D3060; [ISO/IEC 9075-2:2023 §12.4, IW141].
/// A user the owner allows to create roles is out of the reach of a holder
/// not allowed (-104, 42T01), and in reach once the owner allows the holder
/// too. A user that owns a schema is out of reach, as no grant gives the
/// holder what an owner holds, and the owner drops it.
#[test]
fn a_holder_reaches_no_role_creator_nor_schema_owner_beyond_it() {
    let db = reaching();
    committed(&db, "OWNER", &["ALTER USER erin CREATE ROLE"]);
    db.schema("CREATE SCHEMA AUTHORIZATION FRED CREATE TABLE N (K INTEGER)").unwrap();
    assert!(out_of_reach(&db, "ERIN") && out_of_reach(&db, "FRED"), "a role creator, and a schema's owner");
    db.session("OWNER").run("ALTER USER adm CREATE ROLE").unwrap();
    assert!(reached(&db, "ERIN"), "ADM may create roles now");
    db.session("OWNER").run("DROP USER fred").unwrap();
    assert!(!db.is_user("FRED").unwrap());
}

/// Verifies: [EXTENSION] RULES.md D3060; [ISO/IEC 9075-2:2023 §4.42.4,
/// §12.2]. A user granted a privilege on a table, or USAGE on a domain,
/// that the holder does not hold is out of reach (-104, 42T01). The holder
/// reaches it once it holds the privilege itself, or through a role it
/// holds. One granted WITH GRANT OPTION is out of the reach of a holder
/// that holds the privilege without it. MC/DC pairs of a privilege: the
/// holder holding it against not (both granted the user), and holding it
/// grantably against not (both granted the user grantably).
#[test]
fn a_holder_reaches_no_user_granted_a_privilege_it_lacks() {
    let db = reaching();
    committed(
        &db,
        "A",
        &["GRANT SELECT ON T TO dan", "GRANT UPDATE (V) ON T TO erin WITH GRANT OPTION", "GRANT USAGE ON DOMAIN D TO fred"],
    );
    assert!(out_of_reach(&db, "DAN") && out_of_reach(&db, "ERIN") && out_of_reach(&db, "FRED"));
    committed(&db, "A", &["GRANT SELECT ON T TO CLERK", "GRANT UPDATE (V) ON T TO adm", "GRANT USAGE ON DOMAIN D TO adm"]);
    assert!(reached(&db, "DAN") && reached(&db, "FRED"), "SELECT through CLERK, and USAGE");
    assert!(out_of_reach(&db, "ERIN"), "UPDATE(V) held, but not grantably");
    committed(&db, "A", &["GRANT UPDATE (V) ON T TO adm WITH GRANT OPTION"]);
    assert!(reached(&db, "ERIN"), "UPDATE(V) held grantably now");
}

/// Verifies: [EXTENSION] RULES.md D3060, D3065. The refusal of a user out
/// of reach says what it holds and that the holder does not, at the user's
/// name.
#[test]
fn a_refusal_out_of_reach_says_what_the_user_holds() {
    let db = reaching();
    committed(&db, "OWNER", &["GRANT AUDIT TO dan"]);
    let e = db.session("ADM").run("ALTER USER dan CONNECTION LIMIT 1").unwrap_err();
    assert_eq!((e.code, e.sqlstate().as_str(), e.pos), (Code::Privilege, "42T01", Some(11)));
    assert!(e.msg.contains("DAN holds the role AUDIT and ADM does not"), "{}", e.msg);
}
