//! \[EXTENSION\] The users the node's USERS.PINNED names, whose sign-in and
//! protection no SQL statement changes, the owner's among them (RULES.md
//! D3380 to D3385). ALTER USER of a pinned user's password, sign-in or
//! certificate cutoff is refused with SQLSTATE 42T03, NOT PROTECTED with
//! 42T04 and DROP USER with 42T05, while the owner revokes its roles and
//! changes its limits as before. A name no user has pins nothing until the
//! user is made. A change of the setting holds at once, SQL never sets it,
//! and each member of a replica group pins by its own, kept as it is
//! opened again in place. USERS shows whom it pins.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Code;
use turborel::log::{Log, MemoryLog};
use turborel::value::Value;

use super::Reversed;
use crate::common::{failure, rows};
use crate::following::{Given, give, last, primary};
use crate::roles::committed;

/// The refusal of a pinned user's password, sign-in or certificate cutoff.
const SIGN_IN: (Code, &str) = (Code::Privilege, "42T03");
/// The refusal of a pinned user's protection taken away.
const PROTECTION: (Code, &str) = (Code::Privilege, "42T04");
/// The refusal of a pinned user dropped.
const DROPPED: (Code, &str) = (Code::Privilege, "42T05");

/// Gives `db`'s node USERS.PINNED as `list`.
fn pin(db: &Database, list: &str) {
    db.set_setting("USERS.PINNED", &Value::Char(list.into())).unwrap();
}

/// The SQLCODE class and SQLSTATE of the refusal of `sql` run by `user`,
/// and whether its message names USERS.PINNED.
fn refusal(db: &Database, user: &str, sql: &str) -> (Code, String, bool) {
    let s = db.session(user);
    let e = s.run(sql).unwrap_err();
    s.rollback().unwrap();
    (e.code, e.sqlstate().as_str().to_owned(), e.to_string().contains("USERS.PINNED"))
}

/// Whether `sql` is refused as `expected`, its message naming the setting.
fn refused_as(db: &Database, user: &str, sql: &str, expected: (Code, &str)) -> bool {
    refusal(db, user, sql) == (expected.0, expected.1.to_owned(), true)
}

/// A database owned by OWNER, which makes verifiers by `Reversed`. ADM
/// holds USER_ADMIN. SVC, made by the owner, signs in by certificate alone,
/// is protected and holds MONITOR and BACKUP, and DAN is a user ADM
/// manages.
fn serviced() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Reversed)).unwrap();
    for user in ["OWNER", "ADM", "DAN"] {
        db.create_user(user, format!("{user}:x").as_bytes()).unwrap();
    }
    // A user statement runs outside a transaction, so each is committed.
    for sql in ["GRANT USER_ADMIN TO adm", "CREATE USER svc CERTIFICATE", "ALTER USER svc PROTECTED", "GRANT MONITOR, BACKUP TO svc"] {
        committed(&db, "OWNER", &[sql]);
    }
    db
}

/// What USERS shows of SVC, its sign-in and whether it is protected.
fn svc(db: &Database) -> Vec<String> {
    let s = db.session("OWNER");
    let found = rows(&s, "SELECT TRIM(SIGN_IN) || ' ' || TRIM(PROTECTED) FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'SVC'").unwrap();
    s.commit().unwrap();
    found
}

/// Verifies: [EXTENSION] RULES.md D3523. USERS shows PINNED, YES of each
/// user the node's USERS.PINNED names and NO of every other, read as the
/// row is, so a change of the setting shows at once. A name no user has
/// shows nothing, and a user made of that name shows YES from then on.
/// MC/DC pairs of `State::pinned`: a user named and made against one
/// named not made (EVE before and after), and one made and named against
/// one made not named (SVC against ADM).
#[test]
fn users_shows_whom_the_node_pins() {
    let db = serviced();
    let pinned = |db: &Database| {
        let s = db.session("OWNER");
        let found = rows(&s, "SELECT TRIM(USER_NAME) || ' ' || PINNED FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME").unwrap();
        s.commit().unwrap();
        found
    };
    assert_eq!(pinned(&db), ["ADM NO", "DAN NO", "OWNER NO", "SVC NO"]);
    pin(&db, "svc, eve");
    assert_eq!(pinned(&db), ["ADM NO", "DAN NO", "OWNER NO", "SVC YES"], "EVE not made");
    committed(&db, "OWNER", &["CREATE USER eve CERTIFICATE"]);
    assert_eq!(pinned(&db), ["ADM NO", "DAN NO", "EVE YES", "OWNER NO", "SVC YES"]);
    pin(&db, "");
    assert_eq!(pinned(&db), ["ADM NO", "DAN NO", "EVE NO", "OWNER NO", "SVC NO"]);
}

/// Verifies: [EXTENSION] RULES.md D3382, D3383, D3385. With SVC pinned,
/// the owner is refused ALTER USER of SVC's password, its sign-in, by
/// either way, and its certificate cutoff, set or taken away (-104,
/// 42T03), NOT PROTECTED (42T04) and DROP USER (42T05), each message
/// naming USERS.PINNED, and a holder of USER_ADMIN is refused alike.
/// Turborel renames no user, so a rename is no statement at all (-102).
/// SVC still signs in by certificate alone and is protected. The owner
/// revokes its roles, changes its limits and protects it again as before,
/// and manages DAN, not pinned, as before.
#[test]
fn a_pinned_users_sign_in_and_protection_are_refused_to_the_owner() {
    let db = serviced();
    pin(&db, "svc");
    for sql in [
        "ALTER USER svc PASSWORD 'p'",
        "ALTER USER svc SIGN IN BY PASSWORD 'p' OR CERTIFICATE",
        "ALTER USER svc SIGN IN BY CERTIFICATE",
        "ALTER USER svc REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2030-01-01 00:00:00'",
        "ALTER USER svc REFUSE NO CERTIFICATES",
    ] {
        assert!(refused_as(&db, "OWNER", sql, SIGN_IN), "{sql}: {:?}", refusal(&db, "OWNER", sql));
    }
    assert!(refused_as(&db, "OWNER", "ALTER USER svc NOT PROTECTED", PROTECTION));
    assert!(refused_as(&db, "OWNER", "DROP USER svc", DROPPED));
    assert!(refused_as(&db, "ADM", "DROP USER svc", DROPPED), "a holder too");
    assert_eq!(failure(db.session("OWNER").run("ALTER USER svc RENAME TO other")).0, Code::Syntax, "no rename");
    assert_eq!(svc(&db), ["CERTIFICATE YES"], "nothing changed");
    assert!(db.is_user("SVC").unwrap());
    committed(&db, "OWNER", &["REVOKE BACKUP FROM svc RESTRICT", "REVOKE MONITOR FROM svc RESTRICT"]);
    committed(&db, "OWNER", &["ALTER USER svc CONNECTION LIMIT 2", "ALTER USER svc PROTECTED", "ALTER USER svc NO CREATE ROLE"]);
    committed(&db, "OWNER", &["ALTER USER dan PASSWORD 'o'", "ALTER USER dan NOT PROTECTED", "DROP USER dan"]);
    assert!(!db.is_user("DAN").unwrap(), "a user not pinned dropped");
    assert_eq!(svc(&db), ["CERTIFICATE YES"]);
}

/// Verifies: [EXTENSION] RULES.md D3381, D3384. A list that names SVC
/// before it is a user, and "Ops" delimited, pins nothing until each is
/// made. DROP USER of a name no user has is refused as before (-103),
/// not as pinned, and the owner makes SVC. Once made, SVC is pinned, so
/// DROP USER is refused (42T05). A regular name pins its upper case
/// alone, so a user "svc", delimited, is not pinned, and "Ops" is.
#[test]
fn a_user_pinned_before_it_is_made_is_pinned_once_made() {
    let db = Database::new();
    db.set_credentials(Box::new(Reversed)).unwrap();
    db.create_user("OWNER", b"OWNER:x").unwrap();
    pin(&db, "svc, \"Ops\"");
    assert_eq!(failure(db.session("OWNER").run("DROP USER svc")).0, Code::SyntaxRule, "no such user yet");
    committed(&db, "OWNER", &["CREATE USER svc CERTIFICATE", "CREATE USER \"svc\" CERTIFICATE", "CREATE USER \"Ops\" CERTIFICATE"]);
    assert!(refused_as(&db, "OWNER", "DROP USER svc", DROPPED), "made later, pinned");
    assert!(refused_as(&db, "OWNER", "DROP USER \"Ops\"", DROPPED), "a delimited name");
    committed(&db, "OWNER", &["DROP USER \"svc\""]);
    assert!(!db.is_user("svc").unwrap() && db.is_user("SVC").unwrap());
}

/// Verifies: [EXTENSION] RULES.md D3381. A change of USERS.PINNED holds
/// at once, in a session begun before it. Taken away, DROP USER of SVC
/// goes on. SQL sets it neither for the database nor for a session
/// (-104), and a list malformed is refused (-910), the users pinned
/// staying as they were.
#[test]
fn a_change_of_the_pinned_users_holds_at_once_and_sql_never_sets_it() {
    let db = serviced();
    let owner = db.session("OWNER");
    pin(&db, "SVC");
    assert_eq!(failure(owner.run("DROP USER svc")).1, "42T05", "at once");
    assert_eq!(failure(owner.run("SET DATABASE USERS.PINNED = ''")).0, Code::Privilege, "SQL never sets it");
    assert_eq!(failure(owner.run("SET USERS.PINNED = ''")).0, Code::Privilege, "nor a session's");
    assert_eq!(failure(db.set_setting("USERS.PINNED", &Value::Char("SVC,,DAN".into()))).0, Code::Api, "malformed");
    assert_eq!(db.setting("USERS.PINNED").unwrap().to_string(), "SVC", "as it was");
    db.reset_setting("USERS.PINNED").unwrap();
    owner.run("DROP USER svc").unwrap();
    assert!(!db.is_user("SVC").unwrap(), "pinned no more");
}

/// A database opened from `fs` to follow `log`, its log given it.
fn following(fs: &Arc<dyn FileSystem>, log: &Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    give(&db, log, holds, last(log));
    db
}

/// Verifies: [EXTENSION] RULES.md D3381, D3320, D3321. A backup given
/// USERS.PINNED as it follows pins SVC once promoted (42T05). Deposed and
/// opened again in place, it keeps the setting, and promoted again still
/// refuses. Another backup of the same group, its node giving no list,
/// pins nothing, as each member's setting is its own.
#[test]
fn each_member_pins_by_its_own_setting_kept_over_a_reopen() {
    let log = Arc::new(MemoryLog::new());
    let first = primary(&log);
    first.create_user("OWNER", b"").unwrap();
    first.create_user("SVC", b"").unwrap();
    drop(first);
    let backup = following(&(Arc::new(MemoryFileSystem::new()) as Arc<dyn FileSystem>), &log);
    pin(&backup, "SVC");
    backup.promote(Arc::new(MemoryLog::new()) as Arc<dyn Log>).unwrap();
    assert!(refused_as(&backup, "OWNER", "DROP USER svc", DROPPED), "promoted");
    backup.depose().unwrap();
    let holds = backup.reopen().unwrap();
    give(&backup, &log, holds, last(&log));
    assert_eq!(backup.setting("USERS.PINNED").unwrap().to_string(), "SVC", "kept over the reopen");
    backup.promote(Arc::new(MemoryLog::new()) as Arc<dyn Log>).unwrap();
    assert!(refused_as(&backup, "OWNER", "DROP USER svc", DROPPED), "promoted again");
    let other = following(&(Arc::new(MemoryFileSystem::new()) as Arc<dyn FileSystem>), &log);
    other.promote(Arc::new(MemoryLog::new()) as Arc<dyn Log>).unwrap();
    other.session("OWNER").run("DROP USER svc").unwrap();
    assert!(!other.is_user("SVC").unwrap(), "its own node pins nothing");
}
