//! \[EXTENSION\] DATABASE.READ_ONLY in the hands of OPERATOR (RULES.md
//! D3350 to D3353). A holder, never the owner, turns the database read only
//! and back, the switch kept across a restart. The hold stays the host's,
//! refused a holder as the owner is, and the holder's switch lifts no hold.
//! A user without the role is refused the switch, and no grant of the role
//! is taken while the database is read only.

use std::path::Path;

use turborel::db::{Database, OpenOptions};
use turborel::error::Code;
use turborel::value::Value;

use crate::common::{Scratch, failure, os};
use crate::roles::committed;

/// The database in `dir`, opened from its files.
fn open(dir: &Path) -> Database {
    let db = Database::new();
    db.open_files(&os(), dir, &OpenOptions::default()).unwrap();
    db
}

/// `db` owned by OWNER, with APP.T of one row. OPS holds OPERATOR, ADM
/// USER_ADMIN, REP REPLICATION_ADMIN, and APP, CAROL and DAN nothing.
fn operated(db: &Database) {
    for user in ["OWNER", "OPS", "ADM", "REP", "APP", "CAROL", "DAN"] {
        db.create_user(user, b"x").unwrap();
    }
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    committed(db, "APP", &["INSERT INTO T VALUES (1)"]);
    committed(db, "OWNER", &["GRANT OPERATOR TO OPS", "GRANT USER_ADMIN TO ADM", "GRANT REPLICATION_ADMIN TO REP"]);
}

/// The SQLSTATE and message an INSERT into T fails with in a session of
/// APP, none if it is committed.
fn insert(db: &Database) -> Option<(String, String)> {
    let s = db.session("APP");
    let done = s.run("INSERT INTO T VALUES (2)").and_then(|_| s.commit());
    let refused = done.err().map(|e| (e.sqlstate().to_string(), e.msg));
    s.rollback().unwrap();
    refused
}

/// The SQLSTATE of the INSERT's refusal, none if it is committed.
fn insert_state(db: &Database) -> Option<String> {
    insert(db).map(|(state, _)| state)
}

/// The SQLCODE class and SQLSTATE of `sql`'s refusal to `user`, its
/// session rolled back after.
fn refusal(db: &Database, user: &str, sql: &str) -> (Code, String) {
    let s = db.session(user);
    let found = failure(s.run(sql));
    s.rollback().unwrap();
    found
}

/// The value of DATABASE.READ_ONLY in `db`.
fn switch(db: &Database) -> String {
    db.setting("DATABASE.READ_ONLY").unwrap().to_string()
}

/// Verifies: [EXTENSION] RULES.md D3350, D3353. OPS, holding OPERATOR and
/// never the owner, turns the database read only, and a change is refused
/// with SQLSTATE 25006. While it holds, OPS turns it OFF again, and the
/// change is taken. The switch is shared, so what OPS turns ON the owner
/// turns OFF. A user without the role, holding nothing, USER_ADMIN or
/// REPLICATION_ADMIN, is refused it with -104 and 42000, ON or OFF, and the
/// switch stays as it was. MC/DC of the permission, owner and holder:
/// (no, yes) runs, (yes, no) runs, (no, no) refused.
#[test]
fn a_holder_turns_the_database_read_only_and_back() {
    let scratch = Scratch::new("operator-read-only");
    let db = open(&scratch.path("db"));
    operated(&db);
    let ops = db.session("OPS");
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    assert_eq!(switch(&db), "ON");
    assert_eq!(insert_state(&db).as_deref(), Some("25006"));
    ops.run("SET DATABASE database.read_only TO 'OFF'").unwrap();
    assert_eq!(insert_state(&db), None, "taken once OFF");
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    db.session("OWNER").run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert_eq!(switch(&db), "OFF", "the owner turns off what the holder turned on");
    for user in ["CAROL", "ADM", "REP"] {
        let sql = "SET DATABASE DATABASE.READ_ONLY = 'ON'";
        assert_eq!(refusal(&db, user, sql), (Code::Privilege, "42000".to_owned()), "{user}");
    }
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    for user in ["CAROL", "ADM"] {
        let sql = "SET DATABASE DATABASE.READ_ONLY = DEFAULT";
        assert_eq!(refusal(&db, user, sql), (Code::Privilege, "42000".to_owned()), "{user}");
    }
    assert_eq!(switch(&db), "ON", "untouched by the refused");
    ops.run("SET DATABASE DATABASE.READ_ONLY = DEFAULT").unwrap();
    assert_eq!(switch(&db), "OFF");
}

/// Verifies: [EXTENSION] RULES.md D3350. The switch OPS turned on is kept
/// with the database, so it is ON as the database opens again and changes
/// are refused. OPS turns it off after the restart, and they are taken.
#[test]
fn the_holders_switch_is_kept_across_a_restart() {
    let scratch = Scratch::new("operator-read-only-kept");
    let dir = scratch.path("db");
    let db = open(&dir);
    operated(&db);
    db.session("OPS").run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    db.close().unwrap();
    let again = open(&dir);
    assert_eq!(switch(&again), "ON");
    assert_eq!(insert_state(&again).as_deref(), Some("25006"));
    again.session("OPS").run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert_eq!(insert_state(&again), None);
    drop((db, again));
}

/// Verifies: [EXTENSION] RULES.md D3351, D2485. SQL sets neither the hold
/// nor its message for anyone, so OPS is refused each as the owner is,
/// with -104 and 42000 naming the host, not 42T01, and CAROL as before.
/// Under the node's hold READ_ONLY, OPS's switch runs, and turned OFF it
/// lifts no hold, whose message the refusal of a change names. Once the
/// node lifts the hold, the holder's switch alone decides.
#[test]
fn the_hold_stays_the_hosts() {
    let scratch = Scratch::new("operator-hold");
    let db = open(&scratch.path("db"));
    operated(&db);
    for sql in ["SET DATABASE DATABASE.HOLD = 'READ_ONLY'", "SET DATABASE DATABASE.HOLD_MESSAGE = 'maintenance'"] {
        for user in ["OPS", "OWNER", "CAROL"] {
            assert_eq!(refusal(&db, user, sql), (Code::Privilege, "42000".to_owned()), "{user} {sql}");
        }
        let e = db.session("OPS").run(sql).unwrap_err();
        assert!(e.msg.contains("SQL sets for no one") && e.msg.contains("configuration file"), "{}", e.msg);
    }
    db.set_setting("DATABASE.HOLD", &Value::Char("READ_ONLY".into())).unwrap();
    let ops = db.session("OPS");
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    let (state, why) = insert(&db).unwrap();
    assert!(state == "25006" && why.contains("DATABASE.HOLD to READ_ONLY"), "{state} {why}");
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    db.set_setting("DATABASE.HOLD", &Value::Char("OFF".into())).unwrap();
    assert!(insert(&db).unwrap().1.contains("as DATABASE.READ_ONLY is ON"), "the holder's switch alone");
    ops.run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert_eq!(insert(&db), None);
}

/// Verifies: [EXTENSION] RULES.md D3352. While the database is read only,
/// the owner's grant of OPERATOR and its revoke are refused with 25006, so
/// the role is granted before. Once OFF the grant is taken, and DAN turns
/// the switch.
#[test]
fn the_role_is_granted_while_the_database_takes_changes() {
    let scratch = Scratch::new("operator-read-only-grants");
    let db = open(&scratch.path("db"));
    operated(&db);
    db.session("OPS").run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    for sql in ["GRANT OPERATOR TO dan", "REVOKE OPERATOR FROM ops CASCADE"] {
        assert_eq!(refusal(&db, "OWNER", sql).1, "25006", "{sql}");
    }
    db.session("OPS").run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    committed(&db, "OWNER", &["GRANT OPERATOR TO dan"]);
    db.session("DAN").run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    assert_eq!(switch(&db), "ON");
}
