//! \[EXTENSION\] USER_ADMIN, the predefined role whose holders manage the
//! users other than the owner and the holders (RULES.md D2740 to D2749).
//! Only the owner grants and revokes it. A holder creates, alters and
//! drops the users it manages, grants them the roles it administers, sees
//! their rows, and is refused the owner, the holders, itself, and the
//! escalations a holder could try.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, Session, SignIn};
use turborel::error::Code;

use super::Reversed;
use crate::backups::{dir_target, open, options, restored};
use crate::common::{Scratch, failed, failure, rows};
use crate::roles::committed;

/// A database owned by OWNER, which makes verifiers by `Reversed`. ADM and
/// ADM2 hold USER_ADMIN, and CAROL is a user they manage. Role CLERK is
/// granted to ADM WITH ADMIN OPTION, and role AUDIT, which may read A.T,
/// to no one.
fn managed() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Reversed)).unwrap();
    for user in ["OWNER", "ADM", "ADM2", "CAROL"] {
        db.create_user(user, format!("{user}:x").as_bytes()).unwrap();
    }
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER)").unwrap();
    let grants = ["GRANT USER_ADMIN TO ADM, ADM2", "CREATE ROLE CLERK", "GRANT CLERK TO ADM WITH ADMIN OPTION", "CREATE ROLE AUDIT"];
    committed(&db, "OWNER", &grants);
    committed(&db, "A", &["GRANT SELECT ON T TO AUDIT"]);
    db
}

/// The users `s` sees in INFORMATION_SCHEMA.USERS, in order of name.
fn seen(s: &Session) -> Vec<String> {
    let found = rows(s, "SELECT USER_NAME FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME").unwrap();
    s.commit().unwrap();
    found
}

/// The SQLCODE class and SQLSTATE of `sql`'s refusal in `s`, which is
/// rolled back so a user statement may run next.
fn refusal(s: &Session, sql: &str) -> (Code, String) {
    let found = failure(s.run(sql));
    s.rollback().unwrap();
    found
}

/// The refusal of a user a holder does not manage.
fn not_managed() -> (Code, String) {
    (Code::Privilege, "42T01".to_owned())
}

/// Verifies: [EXTENSION] RULES.md D2740, D2742, D2743, D2747. A holder of
/// USER_ADMIN, without the owner's password, creates a user that signs in
/// by certificate, grants it a role it administers, sets its limits, its
/// way of signing in, its password and its default role, alters another
/// user it manages, sees itself and the users it manages in USERS, and
/// drops the user it made. `holds_user_admin` tells the holders.
#[test]
fn a_holder_manages_a_user_without_the_owner() {
    let db = managed();
    assert!(db.holds_user_admin("ADM").unwrap() && !db.holds_user_admin("CAROL").unwrap() && !db.holds_user_admin("OWNER").unwrap());
    let a = db.session("ADM");
    a.run("CREATE USER svc CERTIFICATE CONNECTION LIMIT 3").unwrap();
    assert_eq!((db.sign_in("SVC").unwrap(), db.user_limits("SVC").unwrap().connections), (Some(SignIn::Certificate), Some(3)));
    a.run("GRANT CLERK TO svc").unwrap();
    a.commit().unwrap();
    a.run("ALTER USER svc DEFAULT ROLE CLERK STATEMENT LIMIT 2").unwrap();
    a.run("ALTER USER svc SIGN IN BY PASSWORD 's' OR CERTIFICATE").unwrap();
    a.run("ALTER USER svc PASSWORD 't'").unwrap();
    a.run("ALTER USER carol PASSWORD 'd'").unwrap();
    assert_eq!(db.default_role("SVC").unwrap().as_deref(), Some("CLERK"));
    assert_eq!((db.verifier("SVC").unwrap(), db.verifier("CAROL").unwrap()), (Some(b"SVC:t".to_vec()), Some(b"CAROL:d".to_vec())));
    assert_eq!(seen(&a), ["ADM", "CAROL", "SVC"], "itself and the users it manages, not the owner or another holder");
    assert_eq!(seen(&db.session("CAROL")), ["CAROL"], "any other user sees itself");
    a.run("REVOKE CLERK FROM svc CASCADE").unwrap();
    a.commit().unwrap();
    a.run("DROP USER svc").unwrap();
    assert!(!db.is_user("SVC").unwrap());
}

/// Verifies: [EXTENSION] RULES.md D2743, D2748. A holder is refused,
/// SQLCODE -104 and SQLSTATE 42T01, nothing changed, each statement of a
/// user it does not manage. That is the owner, its password, limits and
/// way of signing in among them; another holder; and itself. ALTER
/// DATABASE OWNER TO stays the owner's, refused as before (-104, 42000). A
/// user that is neither owner nor holder runs no user statement (-104,
/// 42000).
#[test]
fn a_holder_is_refused_the_owner_the_holders_and_itself() {
    let db = managed();
    let a = db.session("ADM");
    let unmanaged = [
        "ALTER USER owner PASSWORD 'p'",
        "ALTER USER owner CONNECTION LIMIT 1",
        "ALTER USER owner SIGN IN BY CERTIFICATE",
        "ALTER USER owner NO DEFAULT ROLE",
        "DROP USER owner",
        "ALTER USER adm2 PASSWORD 'p'",
        "ALTER USER adm2 SIGN IN BY CERTIFICATE",
        "DROP USER adm2",
        "ALTER USER adm PASSWORD 'p'",
        "ALTER USER adm CONNECTION LIMIT 9",
        "ALTER USER adm CREATE ROLE",
        "DROP USER adm",
    ];
    for sql in unmanaged {
        assert_eq!(refusal(&a, sql), not_managed(), "{sql}");
    }
    assert_eq!(refusal(&a, "ALTER DATABASE OWNER TO adm"), (Code::Privilege, "42000".to_owned()));
    assert_eq!(db.owner().unwrap().as_deref(), Some("OWNER"));
    assert_eq!((db.verifier("OWNER").unwrap(), db.verifier("ADM2").unwrap()), (Some(b"OWNER:x".to_vec()), Some(b"ADM2:x".to_vec())));
    assert!(db.user_limits("OWNER").unwrap().is_none() && db.is_user("ADM2").unwrap() && db.is_user("ADM").unwrap());
    let carol = db.session("CAROL");
    assert_eq!(refusal(&carol, "CREATE USER x CERTIFICATE"), (Code::Privilege, "42000".to_owned()), "neither owner nor holder");
    assert_eq!(refusal(&carol, "ALTER USER adm PASSWORD 'p'"), (Code::Privilege, "42000".to_owned()));
}

/// Verifies: [EXTENSION] RULES.md D2741; [ISO/IEC 9075-2:2023 §12.5 GR1].
/// Only the owner grants USER_ADMIN. A holder that creates a user and
/// grants it USER_ADMIN is refused as a grantor that does not administer a
/// role is (-104, 0P000), and so is any other user; its REVOKE is refused
/// (-104, 42000). The owner grants it to users alone, never WITH ADMIN
/// OPTION, to PUBLIC or to a role (-103). It is a role of every database,
/// so no one creates or drops it, and no user takes its name (-103). A new
/// owner revokes the grant the former owner made, and the former owner
/// grants it no more.
#[test]
fn only_the_owner_grants_and_revokes_user_admin() {
    let db = managed();
    let a = db.session("ADM");
    a.run("CREATE USER eve CERTIFICATE").unwrap();
    assert_eq!(refusal(&a, "GRANT USER_ADMIN TO eve"), (Code::Privilege, "0P000".to_owned()), "a holder escalates no user");
    assert_eq!(refusal(&a, "GRANT USER_ADMIN TO adm2"), (Code::Privilege, "0P000".to_owned()));
    assert_eq!(refusal(&a, "REVOKE USER_ADMIN FROM adm2 CASCADE"), (Code::Privilege, "42000".to_owned()));
    assert_eq!(refusal(&db.session("CAROL"), "GRANT USER_ADMIN TO carol"), (Code::Privilege, "0P000".to_owned()));
    assert!(!db.holds_user_admin("EVE").unwrap() && db.holds_user_admin("ADM2").unwrap());
    let o = db.session("OWNER");
    for sql in [
        "GRANT USER_ADMIN TO carol WITH ADMIN OPTION",
        "GRANT USER_ADMIN TO PUBLIC",
        "GRANT USER_ADMIN TO clerk",
        "DROP ROLE USER_ADMIN CASCADE",
        "CREATE ROLE user_admin",
        "CREATE USER user_admin CERTIFICATE",
    ] {
        assert_eq!(refusal(&o, sql), (Code::SyntaxRule, "42000".to_owned()), "{sql}");
    }
    assert!(!db.holds_user_admin("CAROL").unwrap());
    o.run("ALTER DATABASE OWNER TO carol").unwrap();
    committed(&db, "CAROL", &["REVOKE USER_ADMIN FROM adm CASCADE"]);
    assert!(!db.holds_user_admin("ADM").unwrap(), "the grant of the former owner, revoked by the new");
    assert_eq!(refusal(&o, "GRANT USER_ADMIN TO adm"), (Code::Privilege, "0P000".to_owned()), "the former owner");
    committed(&db, "CAROL", &["GRANT USER_ADMIN TO adm"]);
    assert!(db.holds_user_admin("ADM").unwrap());
}

/// Verifies: [EXTENSION] RULES.md D2745; [ISO/IEC 9075-2:2023 §12.5 GR1,
/// §12.4 AR1, IW141]. A holder gives no more than it has. It grants no role
/// it does not administer (-104, 0P000), so the privileges of AUDIT reach
/// no user through it, and it gains none by trying. It creates no role and
/// gives no user the right to without the right itself (-104, 42000), and
/// may once the owner gives it. It makes USER_ADMIN no user's default role
/// (-104), and makes a default role only of a role granted to the user or
/// to PUBLIC (-103). MC/DC pairs of the right given: the holder having the
/// right against not (both giving it), and giving against taking away
/// (both without it).
#[test]
fn a_holder_gives_no_more_than_it_has() {
    let db = managed();
    let a = db.session("ADM");
    assert_eq!(refusal(&a, "GRANT AUDIT TO carol"), (Code::Privilege, "0P000".to_owned()), "a role it does not administer");
    assert_eq!(failed(&a, "SELECT K FROM A.T").code, Code::Privilege, "nor gains AUDIT's privileges");
    a.rollback().unwrap();
    assert_eq!(refusal(&a, "ALTER USER carol CREATE ROLE"), (Code::Privilege, "42000".to_owned()), "a right it lacks");
    a.run("ALTER USER carol NO CREATE ROLE").unwrap();
    assert_eq!(refusal(&a, "CREATE ROLE helpers"), (Code::Privilege, "42000".to_owned()));
    db.session("OWNER").run("ALTER USER adm CREATE ROLE").unwrap();
    a.run("ALTER USER carol CREATE ROLE").unwrap();
    committed(&db, "ADM", &["CREATE ROLE helpers"]);
    assert_eq!(refusal(&a, "ALTER USER carol DEFAULT ROLE USER_ADMIN"), (Code::Privilege, "42000".to_owned()));
    assert_eq!(refusal(&a, "ALTER USER carol DEFAULT ROLE clerk"), (Code::SyntaxRule, "42000".to_owned()), "not granted to CAROL");
    assert_eq!(refusal(&a, "CREATE USER frank CERTIFICATE DEFAULT ROLE clerk"), (Code::SyntaxRule, "42000".to_owned()));
    assert!(!db.is_user("FRANK").unwrap());
    committed(&db, "ADM", &["GRANT clerk TO carol"]);
    a.run("ALTER USER carol DEFAULT ROLE clerk").unwrap();
    committed(&db, "ADM", &["GRANT helpers TO PUBLIC"]);
    a.run("CREATE USER frank CERTIFICATE DEFAULT ROLE helpers").unwrap();
    assert_eq!(
        (db.default_role("CAROL").unwrap(), db.default_role("FRANK").unwrap()),
        (Some("CLERK".to_owned()), Some("HELPERS".to_owned()))
    );
}

/// Verifies: [EXTENSION] RULES.md D2742, D2743. A holder's power is read
/// from the grants at each statement, not from its session's role. A
/// revoke not yet committed refuses nothing, so CREATE USER racing it is
/// made. Once committed, the holder's next statement is refused (-104,
/// 42000), though its session set USER_ADMIN as its role, and it sees
/// itself alone. What it made stays.
#[test]
fn a_holder_revoked_mid_session_is_refused_from_its_next_statement() {
    let db = managed();
    let a = db.session("ADM");
    a.run("SET ROLE 'USER_ADMIN'").unwrap();
    a.run("CREATE USER g1 CERTIFICATE").unwrap();
    let o = db.session("OWNER");
    o.run("REVOKE USER_ADMIN FROM adm CASCADE").unwrap();
    a.run("CREATE USER g2 CERTIFICATE").unwrap();
    o.commit().unwrap();
    assert_eq!(refusal(&a, "CREATE USER g3 CERTIFICATE"), (Code::Privilege, "42000".to_owned()));
    assert_eq!(refusal(&a, "DROP USER g1"), (Code::Privilege, "42000".to_owned()));
    assert_eq!(seen(&a), ["ADM"]);
    assert_eq!((db.is_user("G1").unwrap(), db.is_user("G2").unwrap(), db.is_user("G3").unwrap()), (true, true, false));
}

/// Verifies: [EXTENSION] RULES.md D2744, D3060. A holder does not drop a
/// user that owns a schema (-104, 42T01), as it holds more than the
/// holder. Once the owner drops it, its schema stays its identifier's, and
/// a holder makes no user of that name again (-104, 42T01), so it takes
/// over nothing the user owned. Nor of a dropped holder's name, whose
/// grant of USER_ADMIN stays, nor of any identifier the database knows, a
/// schema's owner or a grantee. A user the holder made, granted a role,
/// and dropped, is no user it makes again. The owner makes the user
/// again, and it owns its schema as before. A name the database knows of
/// nothing is made. MC/DC pairs of the refusal: a name known against one
/// not (both created), creating against dropping (both of DAN, known), and
/// a name no role's against a role's (both known).
#[test]
fn a_holder_makes_no_user_of_a_name_the_database_knows() {
    let db = managed();
    db.schema("CREATE SCHEMA AUTHORIZATION CAROL CREATE TABLE N (K INTEGER)").unwrap();
    committed(&db, "CAROL", &["INSERT INTO N VALUES (7)"]);
    let a = db.session("ADM");
    assert_eq!(refusal(&a, "DROP USER carol"), not_managed(), "a schema's owner holds more than ADM");
    db.session("OWNER").run("DROP USER carol").unwrap();
    assert_eq!(refusal(&a, "CREATE USER carol CERTIFICATE"), not_managed(), "a dropped user's schema");
    db.session("OWNER").run("DROP USER adm2").unwrap();
    assert_eq!(refusal(&a, "CREATE USER adm2 PASSWORD 'p'"), not_managed(), "a dropped holder's grant");
    assert_eq!(refusal(&a, "CREATE USER a CERTIFICATE"), not_managed(), "a schema's owner");
    assert_eq!(refusal(&a, "CREATE USER audit CERTIFICATE"), (Code::SyntaxRule, "42000".to_owned()), "a role's name, as for the owner");
    a.run("CREATE USER dan CERTIFICATE").unwrap();
    committed(&db, "ADM", &["GRANT CLERK TO dan"]);
    a.run("DROP USER dan").unwrap();
    assert_eq!(refusal(&a, "CREATE USER dan CERTIFICATE"), not_managed(), "a grantee of CLERK");
    assert!(!db.is_user("CAROL").unwrap() && !db.is_user("ADM2").unwrap() && !db.is_user("DAN").unwrap());
    a.run("CREATE USER fresh CERTIFICATE").unwrap();
    db.session("OWNER").run("CREATE USER carol PASSWORD 'c'").unwrap();
    assert_eq!(rows(&db.session("CAROL"), "SELECT K FROM N").unwrap(), ["7"]);
}

/// Verifies: [EXTENSION] RULES.md D2742. The owner's new password, its own
/// change, changes nothing of a holder. Its open session and a new one
/// manage users as before.
#[test]
fn the_owners_new_password_leaves_a_holder_as_it_was() {
    let db = managed();
    let a = db.session("ADM");
    db.session("OWNER").run("ALTER USER owner PASSWORD 'new'").unwrap();
    assert_eq!(db.verifier("OWNER").unwrap(), Some(b"OWNER:wen".to_vec()));
    a.run("CREATE USER h1 CERTIFICATE").unwrap();
    db.session("ADM").run("CREATE USER h2 CERTIFICATE").unwrap();
    assert!(db.is_user("H1").unwrap() && db.is_user("H2").unwrap());
}

/// What a test of keeping compares: who holds USER_ADMIN of the users
/// named, and whether ADM manages CAROL now.
fn holders(db: &Database) -> (Vec<bool>, bool) {
    let held = ["OWNER", "ADM", "ADM2", "CAROL"].iter().map(|u| db.holds_user_admin(u).unwrap()).collect();
    let managing = db.session("ADM").run("ALTER USER carol CONNECTION LIMIT 5").is_ok();
    (held, managing)
}

/// Verifies: [EXTENSION] RULES.md D2741; [DESIGN] RULES.md D25. The grants
/// of USER_ADMIN are kept as every role authorization is. After a crash, a
/// grant made before a checkpoint comes back from its image, and a revoke
/// after it from the log; after a clean close, from a checkpoint taken
/// once recovered. A holder then manages users as before.
#[test]
fn user_admin_is_kept_through_a_crash_a_checkpoint_and_a_close() {
    let scratch = Scratch::new("user-admin-reopen");
    let clock = Arc::new(FixedClock::at(1_000));
    let dir = scratch.path("db");
    let db = open(&dir, &clock);
    for user in ["OWNER", "ADM", "ADM2", "CAROL"] {
        db.create_user(user, b"x").unwrap();
    }
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm, adm2"]);
    db.checkpoint().unwrap();
    committed(&db, "OWNER", &["REVOKE USER_ADMIN FROM adm2 CASCADE"]);
    drop(db);
    let expected = (vec![false, true, false, false], true);
    let (db, _) = crate::common::reopened_after_crash(&dir);
    assert_eq!(holders(&db), expected, "replayed");
    db.checkpoint().unwrap();
    db.close().unwrap();
    let db = open(&dir, &clock);
    assert_eq!(holders(&db), expected, "from the image");
}

/// Verifies: [EXTENSION] RULES.md D2741. A backup keeps the grants of
/// USER_ADMIN, and a restore brings back the holders as they were at the
/// backup.
#[test]
fn a_backup_restores_the_holders() {
    let scratch = Scratch::new("user-admin-backup");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    for user in ["OWNER", "ADM", "ADM2", "CAROL"] {
        db.create_user(user, b"x").unwrap();
    }
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm"]);
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    committed(&db, "OWNER", &["REVOKE USER_ADMIN FROM adm CASCADE"]);
    let back = restored(&options(&scratch.path("back"), &location), &clock);
    assert_eq!(holders(&back), (vec![false, true, false, false], true), "as at the backup");
}
