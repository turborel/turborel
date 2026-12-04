//! The role BACKUP (RULES.md D2481), predefined in every database
//! (RULES.md D3000). A user granted it takes backups and restore points, rescans a target and
//! reads the views of backups and of the archive, and does nothing else
//! the owner alone does. It goes on while the node's operator holds the
//! database REFUSED (D2486).

use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel::error::Code;

use super::{base, dir_target, open};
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

/// Verifies: [EXTENSION] RULES.md D2481, D3000. A user granted the role
/// BACKUP, which the owner need not create, takes a backup, a restore point and a rescan, and sees
/// the rows of BACKUPS, RESTORE_POINTS, ARCHIVED_SEGMENTS and
/// ARCHIVE_STATUS, and nothing else, so no table's rows, no copy, no
/// setting and no monitor's view. Before the grant each statement is refused SQLCODE -104
/// and each view shows no row. The cases of granted are no, yes, and, once
/// revoked, no again.
#[test]
fn a_user_granted_backup_takes_backups_and_reads_their_views() {
    let scratch = Scratch::new("backup-role");
    let (db, at) = served(&scratch);
    let (owner, b) = (db.session("OWNER"), db.session("B"));
    for sql in statements(&at) {
        assert_eq!(exec(&b, &sql).unwrap_err(), Code::Privilege, "{sql} before the grant");
    }
    assert_eq!(rows(&b, "SELECT * FROM INFORMATION_SCHEMA.ARCHIVE_STATUS").unwrap(), Vec::<String>::new());
    b.rollback().unwrap();
    exec(&owner, "GRANT BACKUP TO B").unwrap();
    owner.commit().unwrap();
    for sql in statements(&at) {
        exec(&b, &sql).unwrap();
    }
    let backups = "SELECT TRIM(STATE), TRIM(LABEL) FROM INFORMATION_SCHEMA.BACKUPS";
    assert_eq!(rows(&b, backups).unwrap(), ["COMPLETED,nightly"]);
    assert_eq!(rows(&b, "SELECT TRIM(POINT_NAME) FROM INFORMATION_SCHEMA.RESTORE_POINTS").unwrap(), ["BEFORE_LOAD"]);
    assert_eq!(rows(&b, "SELECT TRIM(STATE) FROM INFORMATION_SCHEMA.ARCHIVE_STATUS").unwrap(), ["OFF"]);
    rows(&b, "SELECT * FROM INFORMATION_SCHEMA.ARCHIVED_SEGMENTS").unwrap();
    // Nothing else of the owner's, nor a table's rows, nor a monitor's view.
    assert_eq!(rows(&b, "SELECT * FROM APP.T").unwrap_err(), Code::Privilege);
    // Each of these is direct SQL alone, so it is run, not prepared.
    b.rollback().unwrap();
    let copy = format!("CREATE DATABASE COPY '{}'", scratch.path("copy").display());
    assert_eq!(b.run(&copy).unwrap_err().code, Code::Privilege);
    assert_eq!(b.run("SET DATABASE ARCHIVE.MODE = 'ON'").unwrap_err().code, Code::Privilege);
    assert_eq!(rows(&b, "SELECT * FROM INFORMATION_SCHEMA.FILES").unwrap(), Vec::<String>::new());
    exec(&owner, "REVOKE BACKUP FROM B RESTRICT").unwrap();
    owner.commit().unwrap();
    b.rollback().unwrap();
    assert_eq!(exec(&b, "CREATE RESTORE POINT AFTER_LOAD").unwrap_err(), Code::Privilege, "revoked");
    assert_eq!(rows(&b, backups).unwrap(), Vec::<String>::new(), "revoked");
}

/// Verifies: [EXTENSION] RULES.md D2481, D3000, D3001. Another user that
/// may create roles creates none named BACKUP (-103), and grants the
/// predefined BACKUP to no one (-104, 0P000). B is refused each statement
/// and sees no row of BACKUPS.
#[test]
fn another_user_neither_creates_nor_grants_backup() {
    let scratch = Scratch::new("backup-role-other");
    let (db, at) = served(&scratch);
    let owner = db.session("OWNER");
    exec(&owner, "ALTER USER Z CREATE ROLE").unwrap();
    owner.commit().unwrap();
    let z = db.session("Z");
    assert_eq!(exec(&z, "CREATE ROLE BACKUP").unwrap_err(), Code::SyntaxRule);
    assert_eq!(exec(&z, "GRANT BACKUP TO B").unwrap_err(), Code::Privilege);
    z.rollback().unwrap();
    let b = db.session("B");
    for sql in statements(&at) {
        assert_eq!(exec(&b, &sql).unwrap_err(), Code::Privilege, "{sql}");
    }
    assert_eq!(rows(&b, "SELECT * FROM INFORMATION_SCHEMA.BACKUPS").unwrap(), Vec::<String>::new());
}

/// Verifies: [EXTENSION] RULES.md D2486. While the node's DATABASE.HOLD is
/// REFUSED, a session of a user granted BACKUP is not held out, and takes
/// a backup and a restore point, while the owner's and another user's are
/// held out with SQLSTATE 08T01, told DATABASE.HOLD_MESSAGE as written, or
/// that the database is held if it is empty. READ_ONLY and OFF hold no
/// session out. MC/DC of the refusal, held REFUSED and granted BACKUP:
/// (yes, no) held out, (yes, yes) served, and (no, no) served.
#[test]
fn a_backup_holder_goes_on_while_the_database_is_held() {
    let scratch = Scratch::new("backup-role-held");
    let (db, at) = served(&scratch);
    let owner = db.session("OWNER");
    exec(&owner, "GRANT BACKUP TO B").unwrap();
    owner.commit().unwrap();
    let set = |name: &str, v: &str| db.set_setting(name, &turborel::value::Value::Char(v.into())).unwrap();
    let (b, z) = (db.session("B"), db.session("Z"));
    for hold in ["OFF", "READ_ONLY"] {
        set("DATABASE.HOLD", hold);
        assert!(z.held_out().is_none() && owner.held_out().is_none(), "{hold}");
    }
    set("DATABASE.HOLD", "REFUSED");
    let told = z.held_out().unwrap();
    assert_eq!((told.code, told.sqlstate()), (Code::Connection, turborel::error::SqlState::REFUSED_NOT_RETRIED));
    assert_eq!(told.msg, "the database is held by its operator, and takes no connection");
    set("DATABASE.HOLD_MESSAGE", "the account is suspended, call support");
    assert_eq!(owner.held_out().unwrap().msg, "the account is suspended, call support");
    assert!(b.held_out().is_none(), "BACKUP's holder is served");
    for sql in statements(&at) {
        exec(&b, &sql).unwrap();
    }
    assert!(exec(&b, "INSERT INTO APP.T VALUES (0)").is_err(), "nor a change");
}
