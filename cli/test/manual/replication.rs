//! The examples of the Operator's Guide's chapter on replication, run as
//! printed, on the primary of a group of three nodes in this process,
//! linked over TCP in the clear. The page names the members at
//! db1.example.com:7423 and so on, and each node's port here stands for
//! its member's address. How long ago a member was heard from depends on
//! the time, so its numbers stand for those printed.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::{Decimal, Value};
use turborel_server::replication::{self, Replication};
use turborel_server::settings::{self, MEMBERS, REPLICA, REPLICATION_TLS, TICK_MS};

use super::encryption::counted;
use super::{Client, Example, examples};
use crate::common::Scratch;

/// The page.
const PAGE: &str = "operator/09-replication.md";
/// How long the group is given to serve with every link up.
const PATIENCE: Duration = Duration::from_secs(30);

/// The address the page gives member `n`.
fn printed(n: usize) -> String {
    format!("db{n}.example.com:7423")
}

/// A node of the group, and what replicates it.
struct Node {
    db: Database,
    replica: Replication,
}

/// Member `me` of the group at `ports`, its database in `scratch`, started
/// on `runtime`, the group new. `held` is its port's listener, let go
/// just before it starts so no other test takes the port first.
fn node(scratch: &Scratch, (me, ports): (u32, &[u16]), runtime: &tokio::runtime::Runtime, held: TcpListener) -> Node {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    let number = |n: u32| Value::Exact(Decimal::new(i128::from(n), 0));
    db.set_setting(REPLICATION_TLS, &Value::Char("OFF".into())).unwrap();
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n.saturating_add(1))).collect();
    db.set_setting(REPLICA, &number(me)).unwrap();
    db.set_setting(MEMBERS, &Value::Char(members.join(",").into())).unwrap();
    db.set_setting(TICK_MS, &number(50)).unwrap();
    let dir = scratch.path(&format!("node{me}"));
    let prepared = replication::prepare(&db, &dir, true).unwrap().unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let holds = db.open_following(&fs, &dir, &OpenOptions::default()).unwrap();
    drop(held);
    let replica = prepared.start(&db, runtime.handle(), holds).unwrap();
    Node { db, replica }
}

/// Whether `done` comes true within `PATIENCE`.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// `text` with each node's address the page's for it, kept as wide.
fn as_printed(text: &str, ports: &[u16]) -> String {
    let mut text = text.to_owned();
    for (n, port) in ports.iter().enumerate() {
        let here = format!("localhost:{port}");
        let there = printed(n.saturating_add(1));
        let padded = format!("{here}{}", " ".repeat(there.len().saturating_sub(here.len())));
        text = text.replace(&padded, &there).replace(&here, &there);
    }
    text
}

/// `sql` with each address the page gives a node's, and the address of a
/// member the group does not have yet a port no node listens on.
fn as_run(sql: &str, ports: &[u16]) -> String {
    let mut sql = sql.replace(&printed(4), "localhost:1");
    for (n, port) in ports.iter().enumerate() {
        sql = sql.replace(&printed(n.saturating_add(1)), &format!("localhost:{port}"));
    }
    sql
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D57, D1451. The examples of
/// replication run as printed, by ANN, the database's owner, on the
/// primary of a group of three, its addresses and the times since each
/// member was heard from marked.
#[test]
fn the_replication_examples_run_as_printed() {
    let scratch = Scratch::new("manual-replication");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let held: Vec<TcpListener> = (0..3).map(|_| TcpListener::bind(("127.0.0.1", 0)).unwrap()).collect();
    let ports: Vec<u16> = held.iter().map(|l| l.local_addr().unwrap().port()).collect();
    let nodes: Vec<Node> = held.into_iter().zip(1_u32..).map(|(l, me)| node(&scratch, (me, &ports), &runtime, l)).collect();
    let primary = &nodes[0];
    assert!(eventually(|| primary.replica.driver().serving().is_some() && primary.db.create_user("ANN", b"x").is_ok()), "it serves");
    let mut ann = Client::of(&primary.db, "ANN");
    let connected = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_CONNECTED = 'YES' AND ROLE <> 'UNKNOWN';";
    assert!(eventually(|| ann.shown(connected).lines().nth(2).is_some_and(|l| l.trim() == "3")), "every link is up");
    for (n, example) in examples(PAGE).iter().enumerate() {
        let (sql, printed) = match example {
            Example::Sql { sql, shown: Some(printed) } => (sql, printed),
            Example::Sql { sql, shown: None } => panic!("{PAGE}, example {n}, shows no output:\n{sql}"),
            Example::Shell(_) => continue,
        };
        let shown = counted(&as_printed(&ann.shown(&as_run(sql, &ports)), &ports));
        assert_eq!(shown, counted(printed), "{PAGE}, example {n}:\n{sql}");
    }
    drop(ann);
    for node in nodes {
        node.replica.stop(&node.db).unwrap();
        node.db.close().unwrap();
    }
}
