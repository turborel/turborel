//! \[EXTENSION\] OPERATOR, the predefined role whose holders run a node's
//! operations for the owner, and MONITOR and BACKUP, predefined too
//! (RULES.md D3000 to D3009). The owner alone grants OPERATOR. A holder
//! sets the operator's settings, moves the primary and makes and drops
//! copies, and is refused every other statement of the owner's with
//! SQLSTATE 42T01. A holder of USER_ADMIN grants MONITOR and BACKUP to the
//! users it manages, so a database gets a monitor and a backup user with
//! no owner's session beyond one grant.

use turborel::db::{Database, Session};
use turborel::error::Code;

use crate::common::{Scratch, failure, rows};
use crate::roles::committed;
use crate::store::{base, fs_of, opened, owned, store_at};

/// A database owned by OWNER. OPS holds OPERATOR, ADM USER_ADMIN, and
/// CAROL and DAN nothing.
fn operated() -> Database {
    let db = Database::new();
    for user in ["OWNER", "OPS", "ADM", "CAROL", "DAN"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    committed(&db, "OWNER", &["GRANT OPERATOR TO OPS", "GRANT USER_ADMIN TO ADM"]);
    db
}

/// The SQLCODE class and SQLSTATE of `sql`'s refusal in `s`, which is
/// rolled back so a statement outside a transaction may run next.
fn refusal(s: &Session, sql: &str) -> (Code, String) {
    let found = failure(s.run(sql));
    s.rollback().unwrap();
    found
}

/// The refusal of a holder's statement its role does not permit.
fn not_permitted() -> (Code, String) {
    (Code::Privilege, "42T01".to_owned())
}

/// The refusal of a statement of the owner's to a user holding nothing.
fn not_owner() -> (Code, String) {
    (Code::Privilege, "42000".to_owned())
}

/// The value of setting `name` in `db`, as text.
fn value(db: &Database, name: &str) -> String {
    db.setting(name).unwrap().to_string()
}

/// Verifies: [EXTENSION] RULES.md D3002, D3003, D3004. A holder of
/// OPERATOR, never the owner, sets the operator's settings, the storage
/// limit, the memory budget and the jobs' policy among them, and runs
/// ALTER DATABASE REPLICATION PRIMARY TO, which a database kept by no group
/// refuses for that alone (-910). Every other statement of the owner's is
/// refused it with SQLSTATE 42T01. Those are another setting, a setting
/// the host alone gives, ALTER DATABASE OWNER TO and REPLICATION MEMBERS,
/// a user statement and a backup. A user holding nothing is refused each
/// with 42000 as before. MC/DC of the permission, holder and permitted:
/// (yes, yes) runs, (yes, no) 42T01, (no, yes) and (no, no) 42000.
#[test]
fn a_holder_runs_the_operators_statements_and_no_other() {
    let db = operated();
    let (ops, carol) = (db.session("OPS"), db.session("CAROL"));
    ops.run("SET DATABASE STORAGE.MAX_BYTES = 1000000000").unwrap();
    ops.run("SET DATABASE MEMORY.BUDGET_BYTES = 536870912").unwrap();
    ops.run("SET DATABASE jobs.policy = 'PAUSED'").unwrap();
    let set = (value(&db, "STORAGE.MAX_BYTES"), value(&db, "MEMORY.BUDGET_BYTES"), value(&db, "JOBS.POLICY"));
    assert_eq!(set, ("1000000000".into(), "536870912".into(), "PAUSED".into()));
    ops.run("SET DATABASE STORAGE.MAX_BYTES = DEFAULT").unwrap();
    assert_eq!(value(&db, "STORAGE.MAX_BYTES"), "0");
    assert_eq!(failure(ops.run("ALTER DATABASE REPLICATION PRIMARY TO 2")).0, Code::Api, "past the check, no group");
    for sql in [
        "SET DATABASE ARCHIVE.MODE = 'ON'",
        "SET DATABASE DATABASE.READ_ONLY = 'ON'",
        "SET DATABASE DATABASE.HOLD = 'OFF'",
        "ALTER DATABASE OWNER TO ops",
        "ALTER DATABASE REPLICATION MEMBERS '1=a:1'",
        "CREATE USER eve CERTIFICATE",
        "DROP USER carol",
        "CREATE RESTORE POINT P",
    ] {
        assert_eq!(refusal(&ops, sql), not_permitted(), "{sql}");
    }
    for sql in ["SET DATABASE STORAGE.MAX_BYTES = 1", "SET DATABASE ARCHIVE.MODE = 'ON'", "ALTER DATABASE REPLICATION PRIMARY TO 2"] {
        assert_eq!(refusal(&carol, sql), not_owner(), "{sql}");
    }
    assert_eq!(value(&db, "ARCHIVE.MODE"), "OFF");
    assert!(db.owner().unwrap().as_deref() == Some("OWNER") && !db.is_user("EVE").unwrap());
}

/// Verifies: [EXTENSION] RULES.md D3001, D3005. The owner alone grants and
/// revokes OPERATOR, a holder of USER_ADMIN refused (0P000), to users alone
/// and without the admin option (-103). No one creates a role of its name
/// or drops it (-103). A holder of USER_ADMIN manages no holder of
/// OPERATOR (42T01), so it never signs in as one, and makes OPERATOR no
/// user's default role (-104).
#[test]
fn only_the_owner_grants_operator_and_user_admin_reaches_no_holder() {
    let db = operated();
    committed(&db, "OWNER", &["CREATE ROLE CLERK"]);
    let (o, adm) = (db.session("OWNER"), db.session("ADM"));
    assert_eq!(refusal(&adm, "GRANT OPERATOR TO carol"), (Code::Privilege, "0P000".to_owned()));
    assert_eq!(refusal(&adm, "REVOKE OPERATOR FROM ops CASCADE"), not_owner());
    for sql in [
        "GRANT OPERATOR TO carol WITH ADMIN OPTION",
        "GRANT OPERATOR TO PUBLIC",
        "GRANT OPERATOR TO clerk",
        "DROP ROLE OPERATOR CASCADE",
        "CREATE ROLE operator",
        "CREATE USER operator CERTIFICATE",
    ] {
        assert_eq!(refusal(&o, sql).0, Code::SyntaxRule, "{sql}");
    }
    for sql in ["ALTER USER ops PASSWORD 'mine'", "DROP USER ops", "ALTER USER ops CONNECTION LIMIT 1"] {
        assert_eq!(refusal(&adm, sql), not_permitted(), "{sql}");
    }
    assert_eq!(refusal(&adm, "ALTER USER carol DEFAULT ROLE OPERATOR").0, Code::Privilege);
    committed(&db, "OWNER", &["GRANT OPERATOR TO dan"]);
    db.session("DAN").run("SET DATABASE STORAGE.MAX_BYTES = 1000000000").unwrap();
    committed(&db, "OWNER", &["REVOKE OPERATOR FROM dan CASCADE"]);
    assert_eq!(failure(db.session("DAN").run("SET DATABASE STORAGE.MAX_BYTES = 1")), not_owner(), "revoked");
}

/// Verifies: [EXTENSION] RULES.md D3000, D3001. MONITOR and BACKUP are
/// roles of every database, which no one creates. A holder of USER_ADMIN,
/// with no session of the owner's beyond the one grant, makes a monitoring
/// user and a backup user and grants them MONITOR and BACKUP, and revokes
/// one. It grants neither to a user it does not manage, the owner, itself
/// or a holder of OPERATOR (42T01), nor to PUBLIC or with the admin option
/// (-103). A user holding nothing grants neither (0P000).
#[test]
fn a_holder_of_user_admin_makes_a_monitor_and_a_backup_user() {
    let db = operated();
    let adm = db.session("ADM");
    for sql in ["CREATE USER mon CERTIFICATE", "CREATE USER bak CERTIFICATE"] {
        adm.run(sql).unwrap();
    }
    committed(&db, "ADM", &["GRANT MONITOR TO mon", "GRANT BACKUP TO bak"]);
    let (mon, bak) = (db.session("MON"), db.session("BAK"));
    assert!(mon.may_monitor() && !bak.may_monitor());
    // A database in memory keeps no restore point, but BACKUP's holder is
    // let past the check of who may.
    let taken = bak.run("CREATE RESTORE POINT BEFORE_LOAD");
    assert!(taken.as_ref().err().is_none_or(|e| e.code != Code::Privilege), "{taken:?}");
    assert_eq!(refusal(&mon, "CREATE RESTORE POINT AFTER_LOAD"), not_owner(), "MONITOR takes no backup");
    for grantee in ["owner", "adm", "ops"] {
        assert_eq!(refusal(&adm, &format!("GRANT MONITOR TO {grantee}")), not_permitted(), "{grantee}");
    }
    assert_eq!(refusal(&adm, "GRANT BACKUP TO PUBLIC").0, Code::SyntaxRule);
    assert_eq!(refusal(&adm, "GRANT BACKUP TO carol WITH ADMIN OPTION").0, Code::SyntaxRule);
    assert_eq!(refusal(&db.session("CAROL"), "GRANT MONITOR TO dan"), (Code::Privilege, "0P000".to_owned()));
    assert_eq!(refusal(&db.session("OWNER"), "CREATE ROLE MONITOR").0, Code::SyntaxRule);
    committed(&db, "ADM", &["REVOKE MONITOR FROM mon CASCADE"]);
    assert!(!db.session("MON").may_monitor(), "revoked by the holder");
}

/// Verifies: [EXTENSION] RULES.md D3006. A holder is read from the grants
/// at each statement. A revoke not yet committed refuses nothing. Once
/// committed, the holder's next statement is refused (-104, 42000), though
/// its session set OPERATOR as its role, and what it set stays.
#[test]
fn a_holder_revoked_mid_session_is_refused_from_its_next_statement() {
    let db = operated();
    let ops = db.session("OPS");
    ops.run("SET ROLE 'OPERATOR'").unwrap();
    ops.run("SET DATABASE STORAGE.MAX_BYTES = 1000000000").unwrap();
    let o = db.session("OWNER");
    o.run("REVOKE OPERATOR FROM ops CASCADE").unwrap();
    ops.run("SET DATABASE STORAGE.MAX_BYTES = 2000000000").unwrap();
    o.commit().unwrap();
    assert_eq!(refusal(&ops, "SET DATABASE STORAGE.MAX_BYTES = 3000000000"), not_owner());
    assert_eq!(value(&db, "STORAGE.MAX_BYTES"), "2000000000");
}

/// Verifies: [EXTENSION] RULES.md D3002, D3008. On a store, a holder of
/// OPERATOR, never the owner, makes a copy of the database, sees it in
/// DATABASE_COPIES and drops it. A user holding nothing is refused both
/// (-104) and sees no row.
#[test]
fn a_holder_makes_and_drops_a_copy() {
    let scratch = Scratch::new("operator-copies");
    let store = store_at(&scratch, "store");
    let (dir, copy) = (scratch.path("db"), scratch.path("copy"));
    let db = opened(&fs_of(&store), &dir);
    base(&db, 5);
    owned(&db);
    db.create_user("OPS", b"x").unwrap();
    committed(&db, "OWNER", &["GRANT OPERATOR TO ops"]);
    let (create, name) = (format!("CREATE DATABASE COPY '{}'", copy.display()), copy.display().to_string());
    assert_eq!(refusal(&db.session("APP"), &create), not_owner());
    db.session("OPS").run(&create).unwrap();
    let shown = "SELECT TRIM(COPY_LOCATION) FROM INFORMATION_SCHEMA.DATABASE_COPIES";
    assert_eq!(rows(&db.session("OPS"), shown).unwrap(), std::slice::from_ref(&name));
    assert_eq!(rows(&db.session("APP"), shown).unwrap(), Vec::<String>::new());
    let drop_copy = format!("DROP DATABASE COPY '{name}'");
    assert_eq!(refusal(&db.session("APP"), &drop_copy), not_owner());
    db.session("OPS").run(&drop_copy).unwrap();
    assert_eq!(rows(&db.session("OPS"), shown).unwrap(), Vec::<String>::new());
}

/// Verifies: [EXTENSION] RULES.md D3010. OPERATOR and REPLICATION_ADMIN
/// share ALTER DATABASE REPLICATION PRIMARY TO, which a database kept by
/// no group refuses for that alone (-910), and MEMBERS is
/// REPLICATION_ADMIN's, refused a holder of OPERATOR alone (42T01). A
/// holder of REPLICATION_ADMIN sets no operator's setting (42000). A
/// holder of USER_ADMIN manages neither holder (42T01).
#[test]
fn operator_and_replication_admin_share_the_move_of_the_primary_alone() {
    let db = operated();
    committed(&db, "OWNER", &["GRANT REPLICATION_ADMIN TO carol"]);
    let (ops, carol, adm) = (db.session("OPS"), db.session("CAROL"), db.session("ADM"));
    for s in [&ops, &carol] {
        assert_eq!(refusal(s, "ALTER DATABASE REPLICATION PRIMARY TO 2").0, Code::Api, "past the check, no group");
    }
    let members = "ALTER DATABASE REPLICATION MEMBERS '1=a:1'";
    assert_eq!(refusal(&ops, members), not_permitted(), "REPLICATION_ADMIN's");
    assert_eq!(refusal(&carol, members).0, Code::Api, "past the check, no group");
    assert_eq!(refusal(&carol, "SET DATABASE STORAGE.MAX_BYTES = 1"), not_owner(), "OPERATOR's");
    for target in ["ops", "carol"] {
        assert_eq!(refusal(&adm, &format!("ALTER USER {target} CONNECTION LIMIT 1")), not_permitted(), "{target}");
    }
}
