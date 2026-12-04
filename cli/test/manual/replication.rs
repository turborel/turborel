//! The examples of the Operator's Guide's chapter of replication, run as
//! printed, on a group of three members in one process. Each is a
//! database kept in files, linked to the others over TCP in the clear.

use std::net::TcpListener;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::{Decimal, Value};
use turborel_server::replication::{self, Replication};
use turborel_server::settings::{self, MEMBERS, REPLICA, REPLICATION_TLS, TICK_MS};

use super::{Client, Example, examples};
use crate::common::Scratch;

/// A member of the group, started.
pub(super) struct Member {
    pub(super) db: Database,
    pub(super) replica: Replication,
}

/// The first port `ports` gives, below the range the system gives a
/// listener or a connection of port 0 from on the three platforms, so no
/// other test's socket takes a member's port between its choosing and its
/// node's start.
const FIRST_PORT: u16 = 20_000;

/// The ports `ports` gives a process from, apart from another test
/// process's, as the process number spreads them.
const PORTS_EACH: u16 = 12_000;

/// The port `ports` tries next, in this process.
static NEXT_PORT: AtomicU16 = AtomicU16::new(0);

/// The ports `ports` gave and no node listens on yet, each held by a
/// listener of the test's until its node starts (`member`).
static HELD: Mutex<Vec<TcpListener>> = Mutex::new(Vec::new());

/// Ports free now, `count` of them. They are tried in turn from a place of
/// this process's below the system's own range, each never given twice in
/// the process, and held until its node starts, as the server's tests do.
pub(super) fn ports(count: usize) -> Vec<u16> {
    let spread = u16::try_from(std::process::id() % 97).unwrap() * 120;
    let mut found = Vec::new();
    while found.len() < count {
        let n = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port = FIRST_PORT + spread.wrapping_add(n) % PORTS_EACH;
        if let Ok(held) = TcpListener::bind(("127.0.0.1", port)) {
            HELD.lock().unwrap().push(held);
            found.push(port);
        }
    }
    found
}

/// Lets go of `port`, held since `ports` gave it, for its node to listen.
fn release(port: u16) {
    HELD.lock().unwrap().retain(|l| l.local_addr().is_ok_and(|a| a.port() != port));
}

/// Member `me` of the group at `ports`, its database in `scratch`,
/// started on `runtime`, of a group made new.
pub(super) fn member(scratch: &Scratch, me: u32, ports: &[u16], runtime: &tokio::runtime::Runtime) -> Member {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    let text = |s: &str| Value::Char(s.into());
    let number = |n: u32| Value::Exact(Decimal::new(i128::from(n), 0));
    db.set_setting(REPLICATION_TLS, &text("OFF")).unwrap();
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    db.set_setting(REPLICA, &number(me)).unwrap();
    db.set_setting(MEMBERS, &text(&members.join(","))).unwrap();
    // Ticks slow enough that a backup under a test suite's load keeps
    // hearing its primary.
    db.set_setting(TICK_MS, &number(50)).unwrap();
    let dir = scratch.path(&format!("node{me}"));
    let prepared = replication::prepare(&db, &dir, true).unwrap().unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let holds = db.open_following(&fs, &dir, &OpenOptions::default()).unwrap();
    release(ports[usize::try_from(me).unwrap() - 1]);
    let replica = prepared.start(&db, runtime.handle(), holds).unwrap();
    Member { db, replica }
}

/// \[DESIGN\] Makes OWNER, of the verifier `x`, the owner of `db`, a member
/// just serving (RULES.md D2917). A view change as the members settle may
/// depose it before the change commits, which then holds or not, so each
/// step is made again until it shows done, within `eventually`'s bound.
pub(super) fn owned(db: &Database) {
    assert!(eventually(|| db.verifier("OWNER").ok().flatten().is_some() || db.create_user("OWNER", b"x").is_ok()), "OWNER made");
    assert!(eventually(|| db.owner().ok().flatten().as_deref() == Some("OWNER") || db.set_owner("OWNER").is_ok()), "OWNER owns it");
}

/// \[DESIGN\] How many members `db`'s node is linked to, itself among
/// them, if it knows the view numbered `view` and no other, as
/// INFORMATION_SCHEMA.REPLICAS shows its owner OWNER.
fn linked_in(db: &Database, view: Decimal) -> Option<usize> {
    let session = db.session("OWNER");
    let sql = "SELECT VIEW_NUMBER FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_CONNECTED = 'YES'";
    let mut cursor = session.open_cursor(sql).ok()?;
    let mut count = 0;
    while let Some(row) = cursor.fetch().ok()? {
        let Some(Value::Exact(known)) = row.first() else { return None };
        if known.cmp_value(&view).is_ne() {
            return None;
        }
        count += 1;
    }
    Some(count)
}

/// \[DESIGN\] Whether `group` has settled (RULES.md D2917): its first
/// member serves as primary of a view whose reads it confirmed, so no view
/// change is under way there, and every member knows that view, linked to
/// every member. A view change started anywhere moves some member's view,
/// so the setup and the examples begin in one view.
pub(super) fn settled(group: &[Member]) -> bool {
    let first = group.first().map(|m| m.replica.driver());
    let Some(view) = first.and_then(|d| d.serving().filter(|v| d.confirmed_view() == Some(*v))) else { return false };
    let view = Decimal::new(i128::from(view), 0);
    group.iter().all(|m| linked_in(&m.db, view) == Some(group.len()))
}

/// How many members `db`'s node is linked to, itself among them, as
/// INFORMATION_SCHEMA.REPLICAS shows its owner OWNER.
pub(super) fn connected(db: &Database) -> Option<usize> {
    let session = db.session("OWNER");
    let mut cursor = session.open_cursor("SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_CONNECTED = 'YES'").ok()?;
    let mut count = 0;
    while cursor.fetch().ok()?.is_some() {
        count += 1;
    }
    Some(count)
}

/// Whether `done` comes true within thirty seconds.
pub(super) fn eventually(done: impl Fn() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(30) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D57. The examples of the
/// chapter of replication run as printed, by OWNER, the database's owner,
/// on member 1 as it serves view 0, its links to the others up. The
/// members the pages name `dbN.example.com:7423` are reached at their own
/// ports on this machine, member 4 never started. The primary is handed
/// last to member 2, once the epoch the members' change began serves.
#[test]
fn the_replication_examples_run_as_printed() {
    let scratch = Scratch::new("manual-replication");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(4);
    let group: Vec<Member> = (1..=3).map(|me| member(&scratch, me, &ports[..3], &runtime)).collect();
    let first = &group[0];
    assert!(eventually(|| first.replica.driver().serving().is_some() && first.db.schema("CREATE SCHEMA AUTHORIZATION X").is_ok()));
    owned(&first.db);
    assert!(eventually(|| connected(&first.db) == Some(3)), "its links are up");
    assert!(eventually(|| settled(&group)), "the group settles in one view");
    let mut owner = Client::of(&first.db, "OWNER");
    let page = "operator/09-replication.md";
    let all = examples(page);
    for (n, example) in all.iter().enumerate() {
        let Example::Sql { sql, shown: printed } = example else { continue };
        let mut run = sql.clone();
        for (k, port) in ports.iter().enumerate() {
            run = run.replace(&format!("db{}.example.com:7423", k + 1), &format!("localhost:{port}"));
        }
        if run.contains("PRIMARY TO") {
            // The epoch the example before began serves first, and its
            // members' heartbeats are answered, so member 2 is caught up.
            assert!(eventually(|| first.replica.driver().serving().is_some()), "member 1 serves the epoch");
            std::thread::sleep(Duration::from_secs(1));
            // The epoch begins in a view of its own, and a session of the
            // view before may have ended with it, so the owner connects
            // again.
            owner = Client::of(&first.db, "OWNER");
        }
        let shown = owner.shown(&run);
        assert_eq!(Some(shown.as_str()), printed.as_deref(), "{page}, example {n}:\n{sql}");
    }
    assert_eq!(all.iter().filter(|e| matches!(e, Example::Sql { .. })).count(), 3, "it shows its examples' output");
    drop(owner);
    for m in group {
        m.replica.stop(&m.db).unwrap();
        m.db.close().unwrap();
    }
}
