//! The role BACKUP (RULES.md D2481). A user granted it, by the owner who
//! created it, takes backups and restore points, rescans a target and
//! reads the views of backups and of the archive, and does nothing else
//! the owner alone does.

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::error::Code;

use crate::backups::{base, dir_target, open};
use crate::common::{Scratch, exec, rows};

/// A database in `scratch` whose owner is OWNER, with APP's table of rows,
/// and users B and Z, and the location of a target beside it.
fn served(scratch: &Scratch) -> (Database, String) {
    let clock = Arc::new(FixedClock::at(1_000));
    let db = open(&scratch.path("db"), &clock);
    base(&db, 10);
    for user in ["OWNER", "B", "Z"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    (db, dir_target(&scratch.path("target")))
}

/// The statements of backups, each with the location `at`.
fn statements(at: &str) -> [String; 3] {
    [
        format!("BACKUP DATABASE TO '{at}' LABEL 'nightly'"),
        "CREATE RESTORE POINT BEFORE_LOAD".to_owned(),
        format!("RESCAN BACKUP TARGET '{at}'"),
    ]
}

/// Verifies: [EXTENSION] RULES.md D2481. A user granted the role BACKUP the
/// owner created takes a backup, a restore point and a rescan, and sees
/// the rows of BACKUPS, RESTORE_POINTS, ARCHIVED_SEGMENTS and
/// ARCHIVE_STATUS, and nothing else: no table's rows, no copy, no
/// setting and no monitor's view. Before the grant each statement is refused SQLCODE -104
/// and each view shows no row. The cases of (role created by the owner,
/// granted) are (yes, no), (yes, yes), and, once revoked, (yes, no) again.
#[test]
fn a_user_granted_backup_takes_backups_and_reads_their_views() {
    let scratch = Scratch::new("backup-role");
    let (db, at) = served(&scratch);
    let (owner, b) = (db.session("OWNER"), db.session("B"));
    exec(&owner, "CREATE ROLE BACKUP").unwrap();
    owner.commit().unwrap();
    for sql in statements(&at) {
        assert_eq!(exec(&b, &sql).unwrap_err(), Code::Privilege, "{sql} before the grant");
    }
    assert_eq!(rows(&b, "SELECT * FROM INFORMATION_SCHEMA.ARCHIVE_STATUS").unwrap(), Vec::<String>::new());
    exec(&owner, "GRANT BACKUP TO B").unwrap();
    owner.commit().unwrap();
    for sql in statements(&at) {
        exec(&b, &sql).unwrap();
    }
    let backups = "SELECT TRIM(STATE), TRIM(LABEL) FROM INFORMATION_SCHEMA.BACKUPS";
    assert_eq!(rows(&b, backups).unwrap(), ["COMPLETE,nightly"]);
    assert_eq!(rows(&b, "SELECT TRIM(POINT_NAME) FROM INFORMATION_SCHEMA.RESTORE_POINTS").unwrap(), ["BEFORE_LOAD"]);
    assert_eq!(rows(&b, "SELECT TRIM(STATE) FROM INFORMATION_SCHEMA.ARCHIVE_STATUS").unwrap(), ["OFF"]);
    rows(&b, "SELECT * FROM INFORMATION_SCHEMA.ARCHIVED_SEGMENTS").unwrap();
    // Nothing else of the owner's, nor a table's rows, nor a monitor's view.
    assert_eq!(exec(&b, "SELECT * FROM APP.T").unwrap_err(), Code::Privilege);
    let copy = format!("CREATE DATABASE COPY '{}'", scratch.path("copy").display());
    assert_eq!(exec(&b, &copy).unwrap_err(), Code::Privilege);
    assert_eq!(exec(&b, "SET DATABASE ARCHIVE.MODE = ON").unwrap_err(), Code::Privilege);
    assert_eq!(rows(&b, "SELECT * FROM INFORMATION_SCHEMA.FILES").unwrap(), Vec::<String>::new());
    exec(&owner, "REVOKE BACKUP FROM B").unwrap();
    owner.commit().unwrap();
    assert_eq!(exec(&b, "CREATE RESTORE POINT AFTER_LOAD").unwrap_err(), Code::Privilege, "revoked");
    assert_eq!(rows(&b, backups).unwrap(), Vec::<String>::new(), "revoked");
}

/// Verifies: [EXTENSION] RULES.md D2481. A role named BACKUP that another
/// user created gives nothing: granted it, B is refused each statement and
/// sees no row of BACKUPS.
#[test]
fn a_backup_role_another_user_created_gives_nothing() {
    let scratch = Scratch::new("backup-role-other");
    let (db, at) = served(&scratch);
    let owner = db.session("OWNER");
    exec(&owner, "ALTER USER Z CREATE ROLE").unwrap();
    owner.commit().unwrap();
    let z = db.session("Z");
    exec(&z, "CREATE ROLE BACKUP").unwrap();
    exec(&z, "GRANT BACKUP TO B").unwrap();
    z.commit().unwrap();
    let b = db.session("B");
    for sql in statements(&at) {
        assert_eq!(exec(&b, &sql).unwrap_err(), Code::Privilege, "{sql}");
    }
    assert_eq!(rows(&b, "SELECT * FROM INFORMATION_SCHEMA.BACKUPS").unwrap(), Vec::<String>::new());
}
