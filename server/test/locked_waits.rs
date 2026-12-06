//! Statements through the server that wait for a lock another transaction
//! holds, a row's or a table's (RULES.md D3832). A statement waiting for a lock gives its worker
//! up meanwhile, so more connections than SERVER.WORKERS allows can wait
//! for one transaction, and that transaction still gets a worker to end.

use std::net::TcpStream;
use std::thread;

use turborel::db::Database;
use turborel_client::connection::Connection;
use turborel_server::settings::WORKERS;

use crate::common::{done, rows, start, until, waiting_on};

/// The workers the server runs statements on.
const WORKERS_ALLOWED: i128 = 2;
/// The connections that wait for the row, twice the workers.
const WAITERS: usize = 4;
/// How long a waiter waits for the row before it is refused. A server
/// whose waiters kept the workers would stand until then, and the test
/// then fails rather than hangs. The bound only turns a hang into a
/// failure.
const LOCK_WAIT_MS: u32 = 30_000;

/// The update connection `n` makes of the one row. It sets the column
/// rather than adds to it, as an increment alone is reserved and waits for
/// no lock (RULES.md D452).
fn change(n: usize) -> String {
    format!("UPDATE T SET V = {n} WHERE K = 1")
}

/// Verifies: [EXTENSION] RULES.md D3832, D42, D28. A server of two
/// workers, a connection holding a row it changed, and four connections
/// that each change the same row, so that waiters outnumber the workers.
/// All four wait on the row's lock at once, each having given its worker
/// up, and the holder's COMMIT gets a worker and ends. Each waiter then
/// changes the row in turn and commits, and the row holds a waiter's
/// change.
/// Regression test (R-TEST-7). A waiter kept its worker through its wait,
/// so two waiters held both workers, the other two waited for one, and
/// the holder's COMMIT waited for a worker the waiters would give back
/// only as their waits timed out. This test then saw two connections
/// waiting on LOCK, never four, and two waiters refused.
#[test]
fn waiters_past_the_workers_leave_the_holder_a_worker_to_commit() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let x = db.session("X");
    x.run("INSERT INTO T VALUES (1, 0)").unwrap();
    x.commit().unwrap();
    let server = start(&db, &[(WORKERS, WORKERS_ALLOWED)]);
    let mut holder = server.connect("X");
    assert_eq!(done(&holder.query(&change(0)).unwrap()), 0);
    let waiters: Vec<Connection<TcpStream>> = (0..WAITERS)
        .map(|_| {
            let mut c = server.connect("X");
            assert_eq!(done(&c.query(&format!("SET LOCKS.TIMEOUT_MS = {LOCK_WAIT_MS}")).unwrap()), 0);
            c
        })
        .collect();
    let waiting: Vec<_> = waiters
        .into_iter()
        .zip(1..)
        .map(|(mut c, n)| {
            thread::spawn(move || c.query(&change(n)).and_then(|_| c.query("COMMIT")).map(|o| done(&o)).map_err(|e| e.sqlcode))
        })
        .collect();
    let all = WAITERS.to_string();
    let together = until(|| waiting_on(&db, "OWNER", "LOCK") == all);
    let seen = waiting_on(&db, "OWNER", "LOCK");
    let committed = holder.query("COMMIT").map(|o| done(&o)).map_err(|e| e.sqlcode);
    let told: Vec<_> = waiting.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(together, "all {WAITERS} waiters waited on the row's lock at once, not {seen}");
    assert_eq!(committed, Ok(0), "the holder commits");
    assert!(told.iter().all(|t| *t == Ok(0)), "{told:?}");
    let last = rows(&holder.query("SELECT V FROM T").unwrap());
    assert!((1..=WAITERS).any(|n| last == [n.to_string()]), "a waiter's change last: {last:?}");
}

/// Verifies: [EXTENSION] RULES.md D3832, D42, D27. A server of two
/// workers, a connection holding the lock of a table, exclusive, as it
/// made an assertion keeping totals of it and has not committed, and four
/// connections that each insert into the table, so that waiters for the
/// table's lock outnumber the workers. All four wait on the lock at once,
/// each having given its worker up, and the holder's COMMIT gets a worker
/// and ends. Each insert, its lock taken, finds the table's definitions
/// changed since it began, as the assertion keeps totals of it, and is
/// refused to be run again (D27). Run again, each inserts, the assertion
/// holding, and commits, again while another's commit of the totals
/// refuses it as not serializable.
/// Regression test (R-TEST-7). A waiter for a table's lock kept its worker
/// through its wait, so two waiters held both workers, the other two
/// waited for one, and the holder's COMMIT waited for a worker the
/// waiters would give back only as their waits timed out. This test then
/// saw two connections waiting on LOCK, never four.
#[test]
fn table_lock_waiters_past_the_workers_leave_the_holder_a_worker_to_commit() {
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let server = start(&db, &[(WORKERS, WORKERS_ALLOWED)]);
    let mut holder = server.connect("X");
    assert_eq!(done(&holder.query("CREATE ASSERTION CAPPED CHECK ((SELECT SUM(V) FROM T) <= 100)").unwrap()), 0);
    let waiters: Vec<Connection<TcpStream>> = (0..WAITERS)
        .map(|_| {
            let mut c = server.connect("X");
            assert_eq!(done(&c.query(&format!("SET LOCKS.TIMEOUT_MS = {LOCK_WAIT_MS}")).unwrap()), 0);
            c
        })
        .collect();
    let waiting: Vec<_> = waiters
        .into_iter()
        .zip(1..)
        .map(|(mut c, n)| {
            thread::spawn(move || {
                let insert = format!("INSERT INTO T VALUES ({n}, {n})");
                let refused = c.query(&insert).map(|o| done(&o)).map_err(|e| e.message);
                assert_eq!(done(&c.query("ROLLBACK").unwrap()), 0);
                // The inserts that go on together each read the
                // assertion's kept totals to check it and add to them, so
                // the totals' engine refuses all but the first to commit as
                // not serializable (SQLSTATE 40001, RULES.md D51). A server
                // whose workers outnumber the waiters refuses them so too.
                // One commits each round, so as many rounds as waiters
                // suffice.
                let mut again = Err(String::new());
                for _ in 0..WAITERS {
                    again = c.query(&insert).and_then(|_| c.query("COMMIT")).map(|o| done(&o)).map_err(|e| e.sqlstate);
                    if again.as_ref().is_ok_and(|code| *code == 0) {
                        break;
                    }
                    assert_eq!(again, Err("40001".to_owned()), "refused only as not serializable");
                    assert_eq!(done(&c.query("ROLLBACK").unwrap()), 0);
                }
                (refused, again)
            })
        })
        .collect();
    let all = WAITERS.to_string();
    let together = until(|| waiting_on(&db, "OWNER", "LOCK") == all);
    let seen = waiting_on(&db, "OWNER", "LOCK");
    let committed = holder.query("COMMIT").map(|o| done(&o)).map_err(|e| e.sqlcode);
    let told: Vec<_> = waiting.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(together, "all {WAITERS} waiters waited on the table's lock at once, not {seen}");
    assert_eq!(committed, Ok(0), "the holder commits");
    let changed = |r: &Result<i32, String>| r.as_ref().is_err_and(|m| m.contains("changed after the statement began"));
    assert!(told.iter().all(|(refused, _)| changed(refused)), "{told:?}");
    assert!(told.iter().all(|(_, again)| *again == Ok(0)), "{told:?}");
    assert_eq!(rows(&holder.query("SELECT COUNT(*), SUM(V) FROM T").unwrap()), [format!("{WAITERS},10")]);
}
