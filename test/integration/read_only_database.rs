//! The operator's read-only switch, DATABASE.READ_ONLY (RULES.md D1481).
//! While it is ON every change a session asks for is refused with SQLSTATE
//! 25006, reads, a temporary table's rows and the database's own
//! maintenance go on, and SET DATABASE turns it off again. It is kept
//! across a restart. The node's DATABASE.HOLD holds the database read only
//! over it (D2485).

use std::path::Path;

use turborel::db::{Database, OpenOptions};
use turborel::error::Code;

use crate::common::{Scratch, os, rows};

/// The database in `dir`, opened from its files.
fn open(dir: &Path) -> Database {
    let db = Database::new();
    db.open_files(&os(), dir, &OpenOptions::default()).unwrap();
    db
}

/// Defines APP, of T, a sequence Q and a global temporary table G, and
/// makes APP the database's owner.
fn define(db: &Database) {
    db.create_user("APP", b"").unwrap();
    db.set_owner("APP").unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER) CREATE SEQUENCE Q \
         CREATE GLOBAL TEMPORARY TABLE G (K INTEGER) ON COMMIT PRESERVE ROWS",
    )
    .unwrap();
    db.session("APP").run("INSERT INTO T VALUES (1)").unwrap();
    db.session("APP").commit().unwrap();
}

/// The SQLSTATE `sql` fails with in a session of APP, rolled back after.
fn refused(db: &Database, sql: &str) -> Option<String> {
    let s = db.session("APP");
    let state = s.run(sql).err().map(|e| e.sqlstate().to_string());
    s.rollback().unwrap();
    state
}

/// Verifies: [DESIGN] RULES.md D1481, what the switch refuses. While it is
/// ON, rows of a persistent table, a definition, a grant, an index, a user
/// and a value of a sequence generator are refused with SQLSTATE 25006, as
/// is the commit of a transaction that logged a change before it was
/// turned on, whose change is then undone. Queries, a temporary table's
/// rows, a checkpoint and maintenance run. The session sees the database
/// take no change. SET DATABASE turns it off, and changes are taken again.
/// MC/DC of the commit's test, read only and logged. Both refuse, read only
/// with nothing logged commits (the temporary table's row), and logged
/// while not read only commits (the last INSERT).
#[test]
fn a_read_only_database_refuses_changes_and_runs_its_maintenance() {
    let scratch = Scratch::new("read-only");
    let db = open(&scratch.path("db"));
    define(&db);
    let early = db.session("APP");
    early.run("INSERT INTO T VALUES (2)").unwrap();
    let own = db.session("APP");
    own.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    assert!(!own.takes_changes(), "SERVER_READ_ONLY is YES");
    let commit = early.commit().err().map(|e| (e.code, e.sqlstate().to_string()));
    assert_eq!(commit, Some((Code::TransactionState, "25006".to_owned())), "a logged change is not committed");
    let changes = [
        "INSERT INTO T VALUES (3)",
        "UPDATE T SET K = 4",
        "DELETE FROM T",
        "TRUNCATE TABLE T",
        "CREATE TABLE U (K INTEGER)",
        "DROP TABLE T CASCADE",
        "GRANT SELECT ON T TO PUBLIC",
        "CREATE INDEX TK ON T (K)",
        "CREATE USER BOB WITH PASSWORD 'p'",
        "INSERT INTO G VALUES (NEXT VALUE FOR Q)",
    ];
    for sql in changes {
        assert_eq!(refused(&db, sql), Some("25006".to_owned()), "{sql}");
    }
    assert_eq!(rows(&own, "SELECT K FROM T"), Ok(vec!["1".to_owned()]), "reads go on");
    own.run("INSERT INTO G VALUES (7)").unwrap();
    assert_eq!(rows(&own, "SELECT K FROM G"), Ok(vec!["7".to_owned()]), "a temporary table's rows");
    own.commit().unwrap();
    db.checkpoint().unwrap();
    db.maintain().unwrap();
    own.run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert!(own.takes_changes());
    own.run("INSERT INTO T VALUES (3)").unwrap();
    own.commit().unwrap();
    assert_eq!(rows(&own, "SELECT K FROM T ORDER BY K"), Ok(vec!["1".to_owned(), "3".to_owned()]));
    drop((early, own, db));
}

/// Verifies: [DESIGN] RULES.md D1481, the switch kept. Turned on and the
/// database closed, it is ON as the database opens again, and changes are
/// refused until it is turned off.
#[test]
fn the_switch_is_kept_across_a_restart() {
    let scratch = Scratch::new("read-only-kept");
    let dir = scratch.path("db");
    let db = open(&dir);
    define(&db);
    db.session("APP").run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    db.close().unwrap();
    let again = open(&dir);
    assert_eq!(again.setting("DATABASE.READ_ONLY").unwrap().to_string(), "ON");
    assert_eq!(refused(&again, "INSERT INTO T VALUES (2)"), Some("25006".to_owned()));
    assert!(!again.session("APP").takes_changes());
    again.session("APP").run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert_eq!(refused(&again, "INSERT INTO T VALUES (2)"), None);
    drop((db, again));
}

/// Verifies: [DESIGN] RULES.md D2485. The node's DATABASE.HOLD READ_ONLY
/// refuses a change with SQLSTATE 25006, its message naming the node's
/// setting, whether DATABASE.READ_ONLY is OFF or ON, so the owner's switch
/// never lifts it. SQL may not set it, so the owner cannot lift it either.
/// Reads go on. Set OFF by the node, changes are taken as the owner's
/// switch says. The hold is the node's, so it is kept nowhere and is OFF
/// as the database opens again. MC/DC of the refusal, held or switched on:
/// (yes, no) refused naming the hold, (yes, yes) refused naming the hold,
/// (no, yes) refused naming the switch, and (no, no) taken.
#[test]
fn the_nodes_hold_refuses_changes_over_the_owners_switch() {
    let scratch = Scratch::new("read-only-held");
    let dir = scratch.path("db");
    let db = open(&dir);
    define(&db);
    let hold = |word: &str| db.set_setting("DATABASE.HOLD", &turborel::value::Value::Char(word.into())).unwrap();
    let message = |db: &Database| {
        let s = db.session("APP");
        let msg = s.run("INSERT INTO T VALUES (2)").err().map(|e| (e.sqlstate().to_string(), e.msg));
        s.rollback().unwrap();
        msg
    };
    let own = db.session("APP");
    hold("READ_ONLY");
    let (state, why) = message(&db).unwrap();
    assert_eq!(state, "25006");
    assert!(why.contains("DATABASE.HOLD to READ_ONLY") && why.contains("whatever DATABASE.READ_ONLY says"), "{why}");
    assert!(!own.takes_changes());
    assert_eq!(rows(&own, "SELECT K FROM T"), Ok(vec!["1".to_owned()]), "reads go on");
    own.rollback().unwrap();
    own.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    assert!(message(&db).unwrap().1.contains("DATABASE.HOLD"), "the hold named over the switch");
    own.run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert!(message(&db).unwrap().1.contains("DATABASE.HOLD"), "the owner's switch lifts no hold");
    let lifted = own.run("SET DATABASE DATABASE.HOLD = 'OFF'").unwrap_err();
    assert_eq!(lifted.code, Code::Privilege, "{}", lifted.msg);
    own.rollback().unwrap();
    own.run("SET DATABASE DATABASE.READ_ONLY = 'ON'").unwrap();
    hold("OFF");
    assert!(message(&db).unwrap().1.contains("as DATABASE.READ_ONLY is ON"), "the switch alone");
    own.run("SET DATABASE DATABASE.READ_ONLY = 'OFF'").unwrap();
    assert_eq!(message(&db), None, "neither");
    hold("READ_ONLY");
    db.close().unwrap();
    let again = open(&dir);
    assert_eq!(again.setting("DATABASE.HOLD").unwrap().to_string(), "OFF", "kept nowhere");
    assert_eq!(message(&again), None);
    drop((own, db, again));
}
