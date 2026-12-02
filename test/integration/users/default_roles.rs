//! \[EXTENSION\] A user's default role, the role its sessions start with
//! (RULES.md D2600 to D2606). It is written in CREATE and ALTER USER, shown
//! in INFORMATION_SCHEMA.USERS, set as a session begins where it is still
//! granted, passed over and told where it is not, and kept through a crash,
//! a checkpoint and a backup.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, Session};
use turborel::diagnostics::Event;
use turborel::error::Code;

use crate::backups::{dir_target, open, options, restored};
use crate::common::{Kept, Scratch, exec, failure, limited_owned, rows};
use crate::roles::{committed, owned};

/// `owned`, with role R holding SELECT on A.T, granted to B, and B's
/// default role R.
fn defaulted() -> Database {
    let db = owned();
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B"]);
    committed(&db, "A", &["GRANT SELECT ON T TO R"]);
    exec(&db.session("OWNER"), "ALTER USER B DEFAULT ROLE R").unwrap();
    db
}

/// What the user value functions give, as `CURRENT_USER,CURRENT_ROLE`.
fn who(s: &Session) -> String {
    let shown = rows(s, "VALUES (CURRENT_USER, CURRENT_ROLE)").unwrap().concat();
    s.commit().unwrap();
    shown
}

/// The default role of each user INFORMATION_SCHEMA.USERS shows the owner.
fn shown(db: &Database) -> Vec<String> {
    let s = db.session("OWNER");
    let found = rows(&s, "SELECT USER_NAME, DEFAULT_ROLE FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME").unwrap();
    s.commit().unwrap();
    found
}

/// Verifies: [EXTENSION] RULES.md D2600, D2601, D2604. CREATE USER and
/// ALTER USER write DEFAULT ROLE and NO DEFAULT ROLE, with limits too;
/// USERS shows the role, null for none; a role that is no role is refused
/// (-103), and so is a `<default role>` written twice; a user dropped
/// loses it.
#[test]
fn create_and_alter_user_write_a_default_role() {
    let db = limited_owned();
    let owner = db.session("OWNER");
    committed(&db, "OWNER", &["CREATE ROLE R", "CREATE ROLE S"]);
    exec(&owner, "CREATE USER BOB PASSWORD 'x' DEFAULT ROLE R STATEMENT LIMIT 2").unwrap();
    exec(&owner, "CREATE USER CAROL PASSWORD 'x'").unwrap();
    assert_eq!(shown(&db), ["BOB,R", "CAROL,NULL", "OWNER,NULL"]);
    exec(&owner, "ALTER USER CAROL WORKER LIMIT 1 DEFAULT ROLE S").unwrap();
    exec(&owner, "ALTER USER BOB NO DEFAULT ROLE").unwrap();
    assert_eq!(shown(&db), ["BOB,NULL", "CAROL,S", "OWNER,NULL"]);
    assert_eq!(db.default_role("CAROL").unwrap().as_deref(), Some("S"));
    assert_eq!(db.user_limits("CAROL").unwrap().workers, Some(1), "the limit with it");
    assert_eq!(exec(&owner, "ALTER USER BOB DEFAULT ROLE NONE_SUCH"), Err(Code::SyntaxRule), "D2601: no role");
    assert_eq!(exec(&owner, "CREATE USER DAN PASSWORD 'x' DEFAULT ROLE NONE_SUCH"), Err(Code::SyntaxRule));
    assert!(!db.is_user("DAN").unwrap(), "nothing made");
    assert_eq!(exec(&owner, "ALTER USER BOB DEFAULT ROLE R NO DEFAULT ROLE"), Err(Code::SyntaxRule), "D2600: once");
    assert_eq!(exec(&owner, "ALTER USER CAROL STATEMENT LIMIT 3 DEFAULT ROLE NONE_SUCH"), Err(Code::SyntaxRule));
    assert_eq!(db.user_limits("CAROL").unwrap().statements, None, "D2601: the limit not changed either");
    exec(&owner, "DROP USER CAROL").unwrap();
    exec(&owner, "CREATE USER CAROL PASSWORD 'x'").unwrap();
    assert_eq!(db.default_role("CAROL").unwrap(), None, "a user dropped loses it");
}

/// Verifies: [EXTENSION] RULES.md D2603. A user granted only a role, its
/// default, uses it at once, as SET ROLE of it would; a user granted it
/// with no default does not until SET ROLE; SET ROLE NONE and SET SESSION
/// AUTHORIZATION remove it as they remove any.
#[test]
fn a_session_begins_with_its_users_default_role() {
    let db = defaulted();
    let b = db.session("B");
    assert_eq!(who(&b), "B,R");
    assert_eq!(rows(&b, "SELECT K FROM A.T").unwrap(), ["1"], "R's privilege at once");
    b.commit().unwrap();
    b.run("SET ROLE NONE").unwrap();
    assert_eq!(rows(&b, "SELECT K FROM A.T"), Err(Code::Privilege));
    b.rollback().unwrap();
    committed(&db, "OWNER", &["GRANT R TO C"]);
    let c = db.session("C");
    assert_eq!(who(&c), "C,NULL", "no default, no role");
    committed(&db, "OWNER", &["GRANT R TO OWNER"]);
    exec(&db.session("OWNER"), "ALTER USER OWNER DEFAULT ROLE R").unwrap();
    let o = db.session("OWNER");
    assert_eq!(who(&o), "OWNER,R");
    o.run("SET SESSION AUTHORIZATION 'C'").unwrap();
    assert_eq!(who(&o), "C,NULL", "§19.2 GR8, not C's default");
}

/// Verifies: [EXTENSION] RULES.md D2603. A default role granted to PUBLIC
/// is set though the user holds it through no grant of its own.
#[test]
fn a_default_role_granted_to_public_is_set() {
    let db = owned();
    committed(&db, "OWNER", &["CREATE ROLE P", "GRANT P TO PUBLIC"]);
    db.set_default_role("C", Some("P")).unwrap();
    assert_eq!(who(&db.session("C")), "C,P");
}

/// Verifies: [EXTENSION] RULES.md D2603, D2604. A default role revoked, or
/// dropped, is passed over, and the session begins with no role; the
/// diagnostics are told, at warning level, and `default_role_passed_over`
/// names it; the name stays and USERS shows it; granted again, or made
/// again and granted, it is set once more.
#[test]
fn a_default_role_revoked_or_dropped_is_passed_over_and_told() {
    let db = defaulted();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    assert_eq!(db.default_role_passed_over("B").unwrap(), None, "held");
    committed(&db, "OWNER", &["REVOKE R FROM B CASCADE"]);
    let b = db.session("B");
    assert_eq!(who(&b), "B,NULL", "revoked, passed over");
    let told: Vec<_> = kept.events().into_iter().filter(|e| matches!(e, Event::RolePassedOver { .. })).collect();
    assert!(matches!(told.as_slice(), [Event::RolePassedOver { user, role }] if user == "B" && role == "R"), "{told:?}");
    assert_eq!(db.default_role_passed_over("B").unwrap().as_deref(), Some("R"));
    assert_eq!(db.default_role_passed_over("C").unwrap(), None, "no default role");
    assert_eq!(shown(&db)[0], "B,R", "the name stays");
    committed(&db, "OWNER", &["GRANT R TO B"]);
    assert_eq!(who(&db.session("B")), "B,R", "granted again");
    committed(&db, "OWNER", &["DROP ROLE R CASCADE"]);
    assert_eq!(who(&db.session("B")), "B,NULL", "dropped, passed over");
    assert_eq!(db.default_role("B").unwrap().as_deref(), Some("R"));
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B"]);
    assert_eq!(who(&db.session("B")), "B,R", "made again and granted");
}

/// Verifies: [EXTENSION] RULES.md D2601, D2603, D2607. A user altered
/// while its sessions are open changes none of them; a session begun after
/// takes the new default; one begun after its default is taken away begins
/// with none. [ISO/IEC 9075-2:2023 §4.42.4, §12.7 GR] A role revoked from
/// the user stays the current role of a session that began with it, and
/// so enabled with its privileges, while a session begun after does not
/// set it; the role dropped, its privileges are gone from the open session
/// at once.
#[test]
fn a_user_altered_while_its_sessions_are_open_changes_only_later_ones() {
    let db = defaulted();
    committed(&db, "OWNER", &["CREATE ROLE S", "GRANT S TO B"]);
    let open = db.session("B");
    assert_eq!(who(&open), "B,R");
    exec(&db.session("OWNER"), "ALTER USER B DEFAULT ROLE S").unwrap();
    assert_eq!(who(&open), "B,R", "the open session keeps its role");
    assert_eq!(who(&db.session("B")), "B,S", "a later one takes the new");
    exec(&db.session("OWNER"), "ALTER USER B NO DEFAULT ROLE").unwrap();
    assert_eq!(who(&db.session("B")), "B,NULL");
    assert_eq!(who(&open), "B,R", "nor does NO DEFAULT ROLE change it");
    committed(&db, "OWNER", &["REVOKE R FROM B CASCADE"]);
    assert_eq!(rows(&open, "SELECT K FROM A.T"), Ok(vec!["1".to_owned()]), "§4.42.4: R is still the current role");
    open.commit().unwrap();
    exec(&db.session("OWNER"), "ALTER USER B DEFAULT ROLE R").unwrap();
    assert_eq!(who(&db.session("B")), "B,NULL", "a new session sets it no more");
    committed(&db, "OWNER", &["DROP ROLE R CASCADE"]);
    assert_eq!(rows(&open, "SELECT K FROM A.T"), Err(Code::Privilege), "its privileges destroyed with it");
    open.rollback().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2603; [DESIGN] D520. The owner's
/// role MONITOR may be a default role as any role may; a user holding it
/// sees every session's statements with or without it as its default, as
/// MONITOR is applicable either way; the default sets it as CURRENT_ROLE.
#[test]
fn monitor_may_be_a_default_role() {
    let db = owned();
    committed(&db, "OWNER", &["CREATE ROLE MONITOR", "GRANT MONITOR TO B", "GRANT MONITOR TO C"]);
    db.set_default_role("B", Some("MONITOR")).unwrap();
    let (b, c) = (db.session("B"), db.session("C"));
    assert_eq!(who(&b), "B,MONITOR");
    assert_eq!(who(&c), "C,NULL");
    rows(&db.session("OWNER"), "VALUES 1").unwrap();
    let sql = "SELECT STATEMENT_TEXT FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS WHERE USER_NAME = 'OWNER'";
    let (seen_b, seen_c) = (rows(&b, sql).unwrap(), rows(&c, sql).unwrap());
    assert!(!seen_b.is_empty() && seen_b.iter().all(|t| t != "NULL"), "the owner's texts: {seen_b:?}");
    assert_eq!(seen_b, seen_c, "the same sight either way");
}

/// Verifies: [EXTENSION] RULES.md D2602. A default role is kept through a
/// crash, replayed from its record, and through a checkpoint, from the
/// image; NO DEFAULT ROLE too.
#[test]
fn a_default_role_is_kept_through_a_crash_and_a_checkpoint() {
    let scratch = Scratch::new("default-roles-reopen");
    let clock = Arc::new(FixedClock::at(1_000));
    let dir = scratch.path("db");
    let db = open(&dir, &clock);
    for user in ["OWNER", "B", "C"] {
        db.create_user(user, b"x").unwrap();
    }
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B", "GRANT R TO C"]);
    db.set_default_role("B", Some("R")).unwrap();
    db.set_default_role("C", Some("R")).unwrap();
    db.set_default_role("C", None).unwrap();
    drop(db);
    let (db, _) = crate::common::reopened_after_crash(&dir);
    assert_eq!((db.default_role("B").unwrap().as_deref(), db.default_role("C").unwrap()), (Some("R"), None), "replayed");
    assert_eq!(who(&db.session("B")), "B,R");
    db.checkpoint().unwrap();
    db.close().unwrap();
    let db = open(&dir, &clock);
    assert_eq!((db.default_role("B").unwrap().as_deref(), db.default_role("C").unwrap()), (Some("R"), None), "from the image");
}

/// Verifies: [EXTENSION] RULES.md D2602. A backup keeps the users' default
/// roles, and a restore brings them back, set as sessions begin.
#[test]
fn a_backup_restores_the_default_roles() {
    let scratch = Scratch::new("default-roles-backup");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    for user in ["OWNER", "B"] {
        db.create_user(user, b"x").unwrap();
    }
    committed(&db, "OWNER", &["CREATE ROLE R", "GRANT R TO B"]);
    db.set_default_role("B", Some("R")).unwrap();
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    db.set_default_role("B", None).unwrap();
    let back = restored(&options(&scratch.path("back"), &location), &clock);
    assert_eq!(back.default_role("B").unwrap().as_deref(), Some("R"), "as it was at the backup");
    assert_eq!(who(&back.session("B")), "B,R");
}

/// Verifies: [EXTENSION] RULES.md D2605. `set_role_named` sets a role held,
/// as SET ROLE does, and refuses one not held with 0P000.
#[test]
fn set_role_named_sets_a_role_held() {
    let db = defaulted();
    let c = db.session("C");
    assert_eq!(failure(c.set_role_named("R")), (Code::Privilege, "0P000".to_owned()));
    committed(&db, "OWNER", &["GRANT R TO C"]);
    let c = db.session("C");
    c.set_role_named("R").unwrap();
    assert_eq!(who(&c), "C,R");
}
