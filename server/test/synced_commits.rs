//! Commits through the server that wait for the log's sync (RULES.md
//! D3830, D740). A commit waiting for its group's sync gives its worker up
//! meanwhile, so more connections than SERVER.WORKERS allows can commit
//! while one sync runs, and all of them join the group the next sync makes
//! durable.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel_server::settings::WORKERS;
use turborel_test_support::held::HeldSyncs;

use crate::common::{Scratch, done, rows, start, until, waiting_on};

/// The connections that commit at once, eight times the one worker.
const COMMITTERS: usize = 8;
/// The longest the test waits for the first commit's sync to be held. The
/// bound only turns a hang into a failure.
const HELD_WITHIN: Duration = Duration::from_secs(10);

/// Verifies: [EXTENSION] RULES.md D3830, D740, D42. A server of one
/// worker (SERVER.WORKERS 1), whose database's disk holds its syncs as a
/// slow drive's flush does, takes the commits of eight connections, each
/// with a row inserted, while the first commit's sync is held. All eight
/// wait on the log's sync at once, each having given the worker up, so
/// the seven after the first queue for the next sync while the first
/// runs. Let go, every commit ends, and every row is there. Regression
/// test (R-TEST-7). A commit kept its worker through its wait, so the
/// seven waited for the worker, never for the sync, and no group the log
/// synced was wider than the workers. This test then saw one connection
/// waiting on IO, never eight.
#[test]
fn commits_past_the_workers_wait_for_one_sync_together() {
    let scratch = Scratch::new("synced-commits");
    let disk = Arc::new(HeldSyncs::over(Arc::new(OsFileSystem)));
    let fs: Arc<dyn FileSystem> = Arc::<HeldSyncs>::clone(&disk);
    let db = Database::new();
    db.open_files(&fs, &scratch.dir, &OpenOptions::default()).unwrap();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[(WORKERS, 1)]);
    let mut connections: Vec<_> = (0..COMMITTERS).map(|_| server.connect("X")).collect();
    for (k, c) in connections.iter_mut().enumerate() {
        assert_eq!(done(&c.query(&format!("INSERT INTO T VALUES ({k})")).unwrap()), 0);
    }
    disk.hold(true);
    let commit = |mut c: turborel_client::connection::Connection<std::net::TcpStream>| {
        thread::spawn(move || c.query("COMMIT").map(|o| done(&o)).map_err(|e| e.sqlcode))
    };
    let mut rest = connections.split_off(1);
    let first = commit(connections.remove(0));
    assert!(disk.until_waited(1, HELD_WITHIN), "the first commit's sync held");
    let others: Vec<_> = rest.drain(..).map(commit).collect();
    let all = COMMITTERS.to_string();
    let together = until(|| waiting_on(&db, "OWNER", "IO") == all);
    let seen = waiting_on(&db, "OWNER", "IO");
    disk.hold(false);
    let mut told = vec![first.join().unwrap()];
    told.extend(others.into_iter().map(|t| t.join().unwrap()));
    assert!(together, "all {COMMITTERS} commits waited for the log's sync at once, not {seen}");
    assert!(told.iter().all(|t| *t == Ok(0)), "{told:?}");
    let mut check = server.connect("X");
    assert_eq!(rows(&check.query("SELECT COUNT(*) FROM T").unwrap()), [COMMITTERS.to_string()]);
    drop(check);
    server.stop();
    db.close().unwrap();
}
