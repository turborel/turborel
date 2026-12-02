//! What INFORMATION_SCHEMA.STATEMENT_PROGRESS shows of the statements the
//! connections' sessions run (RULES.md D2641). A scan held between two
//! batches by the test hook shows its row there, and the tests check who
//! sees it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use turborel::clock::FixedClock;
use turborel::db::Database;
use turborel_test_support::database::rows;

use crate::common::start;

/// 2026-11-20 12:00:00 UTC, in microseconds from 1970.
const NOON: i64 = 1_795_176_000_000_000;
/// The rows of T, a few of the executor's batches.
const ROWS: u64 = 6_000;
/// The longest a test waits for the scan to be held.
const WAIT: Duration = Duration::from_secs(60);

/// A database whose owner is OWNER, with the user Z and X's table T of
/// `ROWS` rows, its clock standing at `NOON`.
fn owned() -> Database {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.create_user("Z", b"z").unwrap();
    db.set_clock(Arc::new(FixedClock::at(NOON))).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let x = db.session("X");
    for first in (0..ROWS).step_by(500) {
        let values: Vec<String> = (first..first + 500).map(|k| format!("({k})")).collect();
        x.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    x.commit().unwrap();
    db
}

/// What `user` reads of `sql` in a session of its own on `db`.
fn read(db: &Database, user: &str, sql: &str) -> Vec<String> {
    let s = db.session(user);
    let found = rows(&s, sql).unwrap();
    s.rollback().unwrap();
    found
}

/// Verifies: [EXTENSION] RULES.md D2641, D43. A connection's scan held
/// between two batches shows a row of its node, named by the
/// connection, the plan's identifier, when the statement began and its
/// node's kind, with rows done short of all and an estimate. The
/// database's owner sees it. Another user sees no other's, until granted
/// the role MONITOR, and the connection's own user sees its own. The
/// statement ended, it shows no row.
#[test]
fn a_held_scan_shows_its_progress_to_who_may_see_it() {
    let db = owned();
    let server = start(&db, &[]);
    let mut x = server.connect("X");
    let first = Arc::new(AtomicBool::new(true));
    let (held, holds) = sync_channel::<()>(1);
    let (go, goes) = sync_channel::<()>(1);
    let (held, goes) = (Mutex::new(held), Mutex::new(goes));
    db.pace_progress(Some(Arc::new(move || {
        // Only the first batch is held, so no other statement waits.
        if first.swap(false, Ordering::SeqCst) {
            held.lock().unwrap().send(()).unwrap();
            goes.lock().unwrap().recv().unwrap();
        }
    })))
    .unwrap();
    let scan = thread::spawn(move || {
        let counted = x.query("SELECT COUNT(*) FROM T WHERE K >= 0").unwrap();
        (x, counted)
    });
    holds.recv_timeout(WAIT).unwrap();
    let shown = "SELECT CONNECTION_ID, STATEMENT_BEGAN, NODE_KIND, MEMBER_ID FROM INFORMATION_SCHEMA.STATEMENT_PROGRESS \
                 WHERE NODE_KIND = 'SeqScan'";
    assert_eq!(read(&db, "OWNER", shown), ["1,2026-11-20 12:00:00.000000+00:00,SeqScan,NULL"]);
    let sound = format!(
        "SELECT COUNT(*) FROM INFORMATION_SCHEMA.STATEMENT_PROGRESS WHERE PLAN_ID IS NOT NULL \
         AND ROWS_DONE > 0 AND ROWS_DONE < {ROWS} AND ROWS_ESTIMATED > 0 AND NODE_KIND = 'SeqScan'"
    );
    assert_eq!(read(&db, "OWNER", &sound), ["1"], "short of all, with an estimate");
    let counted = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.STATEMENT_PROGRESS WHERE CONNECTION_ID = 1";
    assert_eq!(read(&db, "Z", counted), ["0"], "not another's");
    assert_ne!(read(&db, "X", counted), ["0"], "its own user's");
    let owner = db.session("OWNER");
    owner.run("CREATE ROLE MONITOR").unwrap();
    owner.run("GRANT MONITOR TO Z").unwrap();
    owner.commit().unwrap();
    assert_ne!(read(&db, "Z", counted), ["0"], "granted MONITOR");
    go.send(()).unwrap();
    let (mut x, _) = scan.join().unwrap();
    db.pace_progress(None).unwrap();
    assert_eq!(read(&db, "OWNER", "SELECT COUNT(*) FROM INFORMATION_SCHEMA.STATEMENT_PROGRESS"), ["0"], "ended");
    x.query("ROLLBACK").unwrap();
}
