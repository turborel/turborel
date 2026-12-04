//! \[EXTENSION\] A user the database's owner protects from every holder of
//! USER_ADMIN (RULES.md D3062 to D3065). ALTER USER ... PROTECTED and NOT
//! PROTECTED are the owner's. A holder alters and drops a protected user
//! no more, nor sees its row. INFORMATION_SCHEMA.USERS shows PROTECTED,
//! and the protection is kept through a crash, a checkpoint, a close and
//! a backup.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::db::backup::BackupOptions;
use turborel::error::Code;

use super::Reversed;
use crate::backups::{dir_target, open, options, restored};
use crate::common::{Scratch, failure, rows};
use crate::roles::committed;

/// A database owned by OWNER, which makes verifiers by `Reversed`. ADM
/// holds USER_ADMIN, and CAROL and DAN are users it manages.
fn protecting() -> Database {
    let db = Database::new();
    db.set_credentials(Box::new(Reversed)).unwrap();
    for user in ["OWNER", "ADM", "CAROL", "DAN"] {
        db.create_user(user, format!("{user}:x").as_bytes()).unwrap();
    }
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm"]);
    db
}

/// The SQLCODE class and SQLSTATE of the refusal of `sql` run by `user`.
fn refusal(db: &Database, user: &str, sql: &str) -> (Code, String) {
    let s = db.session(user);
    let found = failure(s.run(sql));
    s.rollback().unwrap();
    found
}

/// The refusal of a user a holder does not manage or reach.
fn not_managed() -> (Code, String) {
    (Code::Privilege, "42T01".to_owned())
}

/// The users `user` sees in USERS, and whether each is protected, in order
/// of name.
fn seen(db: &Database, user: &str) -> Vec<String> {
    let s = db.session(user);
    let found = rows(&s, "SELECT TRIM(USER_NAME) || ' ' || TRIM(PROTECTED) FROM INFORMATION_SCHEMA.USERS ORDER BY USER_NAME").unwrap();
    s.commit().unwrap();
    found
}

/// Verifies: [EXTENSION] RULES.md D3062, D3064, D3065. The owner protects
/// CAROL. USERS shows the owner PROTECTED YES of CAROL and NO of the
/// others. A holder is refused each ALTER USER and DROP USER of CAROL
/// (-104, 42T01), nothing changed, and no longer sees CAROL, while it
/// manages DAN as before. The owner's own statements of CAROL go on.
/// Protected no more, CAROL is managed by the holder again.
#[test]
fn the_owner_protects_a_user_from_every_holder() {
    let db = protecting();
    db.session("OWNER").run("ALTER USER carol PROTECTED").unwrap();
    assert!(db.is_protected("CAROL").unwrap() && !db.is_protected("DAN").unwrap());
    assert_eq!(seen(&db, "OWNER"), ["ADM NO", "CAROL YES", "DAN NO", "OWNER NO"]);
    assert_eq!(seen(&db, "ADM"), ["ADM NO", "DAN NO"], "CAROL, protected, out of its sight");
    assert_eq!(seen(&db, "CAROL"), ["CAROL YES"], "a user sees itself");
    for sql in [
        "ALTER USER carol PASSWORD 'p'",
        "ALTER USER carol SIGN IN BY CERTIFICATE",
        "ALTER USER carol CONNECTION LIMIT 1",
        "ALTER USER carol NO CREATE ROLE",
        "ALTER USER carol NOT PROTECTED",
        "DROP USER carol",
    ] {
        assert_eq!(refusal(&db, "ADM", sql), not_managed(), "{sql}");
    }
    assert_eq!(db.verifier("CAROL").unwrap(), Some(b"CAROL:x".to_vec()));
    assert!(db.is_user("CAROL").unwrap() && db.is_protected("CAROL").unwrap() && db.user_limits("CAROL").unwrap().is_none());
    db.session("ADM").run("ALTER USER dan CONNECTION LIMIT 2").unwrap();
    db.session("OWNER").run("ALTER USER carol PASSWORD 'o'").unwrap();
    assert_eq!(db.verifier("CAROL").unwrap(), Some(b"CAROL:o".to_vec()), "the owner's statement");
    db.session("OWNER").run("ALTER USER carol NOT PROTECTED").unwrap();
    db.session("ADM").run("ALTER USER carol PASSWORD 'a'").unwrap();
    assert_eq!(db.verifier("CAROL").unwrap(), Some(b"CAROL:a".to_vec()), "managed again");
}

/// Verifies: [EXTENSION] RULES.md D3062. Only the owner protects a user.
/// A holder protecting a user it manages, and the user itself taking its
/// protection away, are refused (-104, 42000), as only the owner's power.
/// A user that does not exist is refused (-103), and so is NOT without
/// PROTECTED (-102). The API protects as the owner does. A user dropped
/// loses its protection, so one made again of its name is not protected.
/// MC/DC pairs of the refusal: the owner against a holder (both of DAN,
/// managed), and a holder of a user it manages against one it does not
/// (CAROL, protected, refused 42T01 instead).
#[test]
fn only_the_owner_protects_a_user() {
    let db = protecting();
    assert_eq!(refusal(&db, "ADM", "ALTER USER dan PROTECTED"), (Code::Privilege, "42000".to_owned()), "a holder");
    db.set_protected("CAROL", true).unwrap();
    assert_eq!(refusal(&db, "ADM", "ALTER USER carol PROTECTED"), not_managed(), "a holder, of a user out of reach");
    assert_eq!(refusal(&db, "CAROL", "ALTER USER carol NOT PROTECTED"), (Code::Privilege, "42000".to_owned()), "the user itself");
    assert_eq!(refusal(&db, "OWNER", "ALTER USER nope PROTECTED"), (Code::SyntaxRule, "42000".to_owned()));
    assert_eq!(refusal(&db, "OWNER", "ALTER USER dan NOT"), (Code::Syntax, "42000".to_owned()));
    assert!(!db.is_protected("DAN").unwrap() && db.is_protected("CAROL").unwrap());
    db.session("OWNER").run("ALTER USER dan PROTECTED").unwrap();
    assert!(db.is_protected("DAN").unwrap(), "the owner, of a user the holder manages");
    db.session("OWNER").run("DROP USER carol").unwrap();
    db.create_user("CAROL", b"CAROL:y").unwrap();
    assert!(!db.is_protected("CAROL").unwrap(), "a user made again of a dropped user's name");
    assert!(db.set_protected("NOPE", true).is_err());
}

/// What a test of keeping compares: whether CAROL and DAN are protected,
/// and whether ADM is refused DAN's limit.
fn kept(db: &Database) -> (bool, bool, bool) {
    let refused = db.session("ADM").run("ALTER USER dan CONNECTION LIMIT 5").is_err();
    (db.is_protected("CAROL").unwrap(), db.is_protected("DAN").unwrap(), refused)
}

/// The users ADM and DAN, CAROL and the owner OWNER, in a database opened
/// in `dir`, ADM a holder of USER_ADMIN.
fn opened_with_users(dir: &std::path::Path, clock: &Arc<FixedClock>) -> Database {
    let db = open(dir, clock);
    for user in ["OWNER", "ADM", "CAROL", "DAN"] {
        db.create_user(user, b"x").unwrap();
    }
    committed(&db, "OWNER", &["GRANT USER_ADMIN TO adm"]);
    db
}

/// Verifies: [EXTENSION] RULES.md D3063; [DESIGN] RULES.md D25. A user's
/// protection is logged and kept. After a crash, CAROL's protection, made
/// before a checkpoint, comes back from its image, and DAN's, made after
/// it, from the log, as does CAROL's taken away; after a clean close,
/// from a checkpoint taken once recovered. The holder is refused DAN
/// after each.
#[test]
fn protection_is_kept_through_a_crash_a_checkpoint_and_a_close() {
    let scratch = Scratch::new("user-protected-reopen");
    let clock = Arc::new(FixedClock::at(1_000));
    let dir = scratch.path("db");
    let db = opened_with_users(&dir, &clock);
    db.session("OWNER").run("ALTER USER carol PROTECTED").unwrap();
    db.checkpoint().unwrap();
    db.session("OWNER").run("ALTER USER dan PROTECTED").unwrap();
    db.session("OWNER").run("ALTER USER carol NOT PROTECTED").unwrap();
    drop(db);
    let (db, _) = crate::common::reopened_after_crash(&dir);
    assert_eq!(kept(&db), (false, true, true), "replayed");
    db.checkpoint().unwrap();
    db.close().unwrap();
    let db = open(&dir, &clock);
    assert_eq!(kept(&db), (false, true, true), "from the image");
}

/// Verifies: [EXTENSION] RULES.md D3063. A backup keeps the users the owner
/// protects, and a restore brings them back as they were at the backup.
#[test]
fn a_backup_restores_the_protected_users() {
    let scratch = Scratch::new("user-protected-backup");
    let clock = Arc::new(FixedClock::at(1_000));
    let db = opened_with_users(&scratch.path("db"), &clock);
    db.set_protected("DAN", true).unwrap();
    let location = dir_target(&scratch.path("target"));
    db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
    db.set_protected("DAN", false).unwrap();
    let back = restored(&options(&scratch.path("back"), &location), &clock);
    assert_eq!(kept(&back), (false, true, true), "as at the backup");
}
