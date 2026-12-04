//! The node's bound on where backups go, BACKUP.TARGETS (RULES.md D3050 to
//! D3054). With a list given, a user granted BACKUP, and the owner too,
//! back up to and rescan a listed target, or one below it, and are refused
//! any other with SQLSTATE 42T02, nothing written and no directory made.
//! ARCHIVE.TARGET is always allowed, SET DATABASE may name no other, and
//! SQL never sets the list.

use std::path::Path;
use std::sync::Arc;

use turborel::clock::FixedClock;
use turborel::db::{Database, Session};
use turborel::error::{Code, SqlState};
use turborel::value::Value;

use super::{base, dir_target, open};
use crate::common::{Scratch, rows};

/// A database in `scratch` whose owner is OWNER, with APP's table of rows,
/// and B granted BACKUP, its node's BACKUP.TARGETS listing the directory
/// `kept` of `scratch`, as a bare path, and `memory:kept`.
fn listed(scratch: &Scratch) -> Database {
    let db = open(&scratch.path("db"), &Arc::new(FixedClock::at(1_000)));
    base(&db, 10);
    for user in ["OWNER", "B"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    let owner = db.session("OWNER");
    owner.run("CREATE ROLE BACKUP").unwrap();
    owner.run("GRANT BACKUP TO B").unwrap();
    owner.commit().unwrap();
    let targets = format!(" {} ; memory:kept ", scratch.path("kept").display());
    db.set_setting("BACKUP.TARGETS", &Value::Char(targets.as_str().into())).unwrap();
    db
}

/// The SQLCODE's code and SQLSTATE of `sql` refused to `s`.
fn refusal(s: &Session, sql: &str) -> (Code, SqlState) {
    let e = s.run(sql).unwrap_err();
    (e.code, e.sqlstate())
}

/// The refusal of a target the node does not allow.
const NOT_ALLOWED: (Code, SqlState) = (Code::Privilege, SqlState::TARGET_NOT_ALLOWED);

/// What the refusal of `memory:elsewhere` says, as the Operator's Guide
/// shows it.
const TOLD: &str = concat!(
    "[EXTENSION] RULES.md D3050: the backup target memory:elsewhere ",
    "is under none of the node's BACKUP.TARGETS, nor ARCHIVE.TARGET"
);

/// The backups the history records, by state.
fn recorded(s: &Session) -> Vec<String> {
    let found = rows(s, "SELECT TRIM(STATE), COUNT(*) FROM INFORMATION_SCHEMA.BACKUPS GROUP BY STATE").unwrap();
    s.commit().unwrap();
    found
}

/// `BACKUP DATABASE TO` the location of the directory `path`.
fn backup_to(path: &Path) -> String {
    format!("BACKUP DATABASE TO '{}'", path.display())
}

/// Verifies: [EXTENSION] RULES.md D3050, D3052. With BACKUP.TARGETS set, a
/// user granted BACKUP backs up to a listed directory, below it by either
/// spelling, and to a listed scheme's location, and rescans them. A backup
/// or a rescan of an unlisted directory or scheme is refused with SQLCODE
/// -104, SQLSTATE 42T02, the directory not made and the history recording
/// nothing more, and the refusal says why as the Operator's Guide shows.
/// CREATE RESTORE POINT names no target and goes on.
#[test]
fn a_backup_holder_backs_up_only_to_a_listed_target() {
    let scratch = Scratch::new("backup-targets-listed");
    let db = listed(&scratch);
    let b = db.session("B");
    b.run(&backup_to(&scratch.path("kept"))).unwrap();
    b.run(&format!("BACKUP DATABASE TO '{}'", dir_target(&scratch.path("kept").join("nightly")))).unwrap();
    b.run("BACKUP DATABASE TO 'memory:kept' LABEL 'in memory'").unwrap();
    b.run(&format!("RESCAN BACKUP TARGET '{}'", scratch.path("kept").display())).unwrap();
    let other = scratch.path("other");
    assert_eq!(refusal(&b, &backup_to(&other)), NOT_ALLOWED, "an unlisted directory");
    assert_eq!(refusal(&b, &backup_to(&other.join("deeper"))), NOT_ALLOWED, "below an unlisted directory");
    let elsewhere = b.run("BACKUP DATABASE TO 'memory:elsewhere'").unwrap_err();
    assert_eq!((elsewhere.code, elsewhere.sqlstate(), elsewhere.msg.as_str()), (NOT_ALLOWED.0, NOT_ALLOWED.1, TOLD), "of a scheme");
    assert_eq!(refusal(&b, "BACKUP DATABASE TO 'memory:kept-more'"), NOT_ALLOWED, "one the listed one begins");
    assert_eq!(refusal(&b, &format!("RESCAN BACKUP TARGET '{}'", dir_target(&other))), NOT_ALLOWED, "a rescan");
    assert!(!other.exists(), "no directory made");
    assert_eq!(recorded(&b), ["COMPLETED,3"], "nothing more recorded");
    b.run("CREATE RESTORE POINT LISTED").unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3051, D3053, D3054. The owner is held
/// to BACKUP.TARGETS as any user is. A location that takes a `..` step is
/// refused, though it lands in a listed directory, with nothing made.
/// SQL never sets the list. SET DATABASE of an ARCHIVE.TARGET it does not
/// hold is refused, and of one below a listed target, or none, is taken.
/// An ARCHIVE.TARGET the host gave is always allowed. With the list put
/// back to empty, every target is allowed again.
#[test]
fn the_owner_is_held_to_the_targets_and_cannot_widen_them() {
    let scratch = Scratch::new("backup-targets-owner");
    let db = listed(&scratch);
    let owner = db.session("OWNER");
    let (kept, other) = (scratch.path("kept"), scratch.path("other"));
    assert_eq!(refusal(&owner, &backup_to(&other)), NOT_ALLOWED, "the owner held too");
    let climbs = format!("BACKUP DATABASE TO '{}/../kept'", kept.join("inner").display());
    assert_eq!(refusal(&owner, &climbs), NOT_ALLOWED, "a '..' step");
    assert!(!kept.join("inner").exists() && !other.exists(), "nothing made");
    assert_eq!(owner.run("SET DATABASE BACKUP.TARGETS = ''").unwrap_err().code, Code::Privilege, "SQL never sets it");
    let archive_at = |path: &Path| format!("SET DATABASE ARCHIVE.TARGET = '{}'", dir_target(path));
    assert_eq!(refusal(&owner, &archive_at(&other)), NOT_ALLOWED, "an archive outside");
    owner.run(&archive_at(&kept.join("archive"))).unwrap();
    owner.run("SET DATABASE ARCHIVE.TARGET = ''").unwrap();
    let archive = scratch.path("archive");
    db.set_setting("ARCHIVE.TARGET", &Value::Char(dir_target(&archive).as_str().into())).unwrap();
    owner.run(&format!("BACKUP DATABASE TO '{}'", dir_target(&archive))).unwrap();
    db.reset_setting("BACKUP.TARGETS").unwrap();
    owner.run(&backup_to(&other)).unwrap();
    assert_eq!(recorded(&owner), ["COMPLETED,2"], "to the archive and, unbounded, anywhere");
}
