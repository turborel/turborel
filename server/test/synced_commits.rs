//! Commits through the server that wait for the log's sync (RULES.md
//! D3830, D740). A commit waiting for its group's sync gives its worker up
//! meanwhile, so more connections than SERVER.WORKERS allows can commit
//! while one sync runs, and all of them join the group the next sync makes
//! durable.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use turborel::db::Database;
use turborel::disk::io::Durability;
use turborel::error::Result;
use turborel::log::{Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel_server::settings::WORKERS;

use crate::common::{done, start};

/// The connections that commit at once, eight times the one worker.
const COMMITTERS: usize = 8;
/// How many times the test looks for the commits waiting, a few
/// milliseconds apart. The bound only turns a hang into a failure.
const LOOKS: usize = 2_000;
/// The pause between two looks.
const PAUSE: Duration = Duration::from_millis(5);

/// A memory log whose syncs wait while it is held, counted as each begins
/// (RULES.md D6, a test-local plug-in), as a slow disk's flush holds them.
#[derive(Default)]
struct Gated {
    log: MemoryLog,
    held: Mutex<bool>,
    opened: Condvar,
    syncs: AtomicUsize,
}

impl Gated {
    fn hold(&self, held: bool) {
        *self.held.lock().unwrap() = held;
        self.opened.notify_all();
    }
}

impl Log for Gated {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }
    fn set_durability(&self, durability: Durability) {
        self.log.set_durability(durability);
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        self.syncs.fetch_add(1, Ordering::SeqCst);
        let mut held = self.held.lock().unwrap();
        while *held {
            held = self.opened.wait(held).unwrap();
        }
        drop(held);
        self.log.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.log.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.log.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.log.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.log.bytes_between(from, to)
    }
}

/// The connections of `db` waiting for the log's sync, as its owner reads
/// CONNECTIONS through a session of its own, embedded, which takes no
/// worker of the server's.
fn waiting_on_io(db: &Database) -> String {
    let session = db.session("OWNER");
    let mut cursor = session.open_cursor("SELECT COUNT(*) FROM INFORMATION_SCHEMA.CONNECTIONS WHERE WAITING_ON = 'IO'").unwrap();
    let row = cursor.fetch().unwrap().unwrap();
    drop(cursor);
    session.rollback().unwrap();
    row[0].to_string()
}

/// Waits until `seen` is true, looking `LOOKS` times, and tells whether
/// it was.
fn until(mut seen: impl FnMut() -> bool) -> bool {
    (0..LOOKS).any(|_| {
        let now = seen();
        if !now {
            thread::sleep(PAUSE);
        }
        now
    })
}

/// Verifies: [EXTENSION] RULES.md D3830, D740, D42. A server of one
/// worker (SERVER.WORKERS 1) whose log holds its syncs takes the commits
/// of eight connections, each with a row inserted, while the first
/// commit's sync is held. All eight wait on the log's sync at once, each
/// having given the worker up, so the seven after the first queue for the
/// next sync while the first runs. Let go, every commit ends, and every
/// row is there. Regression test (R-TEST-7). A commit kept its worker
/// through its wait, so the seven waited for the worker, never for the
/// sync, and no group the log synced was wider than the workers. This
/// test then saw one connection waiting on IO, never eight.
#[test]
fn commits_past_the_workers_wait_for_one_sync_together() {
    let gated = Arc::new(Gated::default());
    let db = Database::new();
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
    db.set_log(Arc::clone(&gated) as Arc<dyn Log>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER)").unwrap();
    let server = start(&db, &[(WORKERS, 1)]);
    let mut connections: Vec<_> = (0..COMMITTERS).map(|_| server.connect("X")).collect();
    for (k, c) in connections.iter_mut().enumerate() {
        assert_eq!(done(&c.query(&format!("INSERT INTO T VALUES ({k})")).unwrap()), 1);
    }
    let before = gated.syncs.load(Ordering::SeqCst);
    gated.hold(true);
    let commit = |mut c: turborel_client::connection::Connection<std::net::TcpStream>| {
        thread::spawn(move || c.query("COMMIT").map(|o| done(&o)).map_err(|e| e.sqlcode))
    };
    let mut rest = connections.split_off(1);
    let first = commit(connections.remove(0));
    assert!(until(|| gated.syncs.load(Ordering::SeqCst) > before), "the first commit's sync held");
    let others: Vec<_> = rest.drain(..).map(commit).collect();
    let all = COMMITTERS.to_string();
    let together = until(|| waiting_on_io(&db) == all);
    let seen = waiting_on_io(&db);
    gated.hold(false);
    let mut told = vec![first.join().unwrap()];
    told.extend(others.into_iter().map(|t| t.join().unwrap()));
    assert!(together, "all {COMMITTERS} commits waited for the log's sync at once, not {seen}");
    assert!(told.iter().all(|t| *t == Ok(0)), "{told:?}");
    let mut check = server.connect("X");
    assert_eq!(crate::common::rows(&check.query("SELECT COUNT(*) FROM T").unwrap()), [COMMITTERS.to_string()]);
}
