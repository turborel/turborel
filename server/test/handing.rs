//! A group's primacy handed to a member by ALTER DATABASE REPLICATION
//! PRIMARY TO (RULES.md D1490), and a new member seeded from a backup and
//! the archive (RULES.md D1492), on nodes over TCP in the clear.

use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use turborel::error::{Code, SqlState};
use turborel_client::connection::{self, Connection, Trust};
use turborel_server::settings::seeding::{SEED_ARCHIVE, SEED_BACKUP};

use crate::common::{Running, Scratch};
use crate::replication::{Node, eventually, on_primary, ports, primary, start, start_with};

/// Node `node`'s member number.
fn me(node: &Node) -> u32 {
    node.replica.transport().me().0
}

/// Commits row `k` of Y.T on the node serving.
fn insert(nodes: &[Node], k: u32) {
    on_primary(nodes, |db| {
        let s = db.session("Y");
        s.run(&format!("INSERT INTO T VALUES ({k})")).map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
}

/// The rows `1` to `n` of Y.T, as text.
fn through(n: u32) -> Vec<String> {
    (1..=n).map(|k| k.to_string()).collect()
}

/// The owner made on the first node serving, and Y.T made, holding row 1.
fn owned(nodes: &[Node]) {
    let first = primary(nodes, "X");
    first.db.create_user("OWNER", b"x").unwrap();
    first.db.set_owner("OWNER").unwrap();
    on_primary(nodes, |db| {
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").map(drop).map_err(|e| e.code)
    });
    insert(nodes, 1);
}

/// Hands the primacy to member `to` from whichever node serves, again
/// while under load a hand-over is refused or its node is deposed first.
/// It returns once one has begun, the node that began it having stopped
/// serving as the statement returned.
fn hand_to(nodes: &[Node], to: u32) {
    let statement = format!("ALTER DATABASE REPLICATION PRIMARY TO {to}");
    assert!(
        eventually(|| {
            let Some(node) = nodes.iter().find(|n| n.serves()) else { return false };
            if me(node) == to {
                return true;
            }
            let begun = node.db.session("OWNER").run(&statement).is_ok();
            assert!(!begun || !node.serves(), "member {} handed its primacy over and serves on", me(node));
            begun
        }),
        "the primacy was not handed to {to}: {:?}",
        nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
    );
}

/// Verifies: [EXTENSION] RULES.md D1490. A group of three nodes has its
/// primacy handed by the owner, on the primary, to each member in turn.
/// Each primary that began it serves no more as the statement returns, and
/// the member serves, takes rows and holds every row before. The statement
/// is refused (SQLSTATE TBR03) for a member of no group and for the
/// primary itself, the primary serving on, and a backup refuses it
/// (SQLCODE -917).
#[test]
fn the_primacy_is_handed_to_each_member_in_turn() {
    let scratch = Scratch::new("replication-hand-over");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    owned(&nodes);
    let refused = |db: &turborel::db::Database, to: u32| {
        let found = db.session("OWNER").run(&format!("ALTER DATABASE REPLICATION PRIMARY TO {to}"));
        found.err().map(|e| (e.code, e.state))
    };
    let tbr03 = Some((Code::Api, Some(SqlState::HAND_OVER_REFUSED)));
    // Each is asked of whichever node serves as it is asked, and again
    // until one refuses it, as under load a view change may come between.
    let serving = || nodes.iter().find(|n| n.serves());
    assert!(eventually(|| serving().is_some_and(|n| refused(&n.db, 9) == tbr03)), "no member 9");
    assert!(eventually(|| serving().is_some_and(|n| refused(&n.db, me(n)) == tbr03)), "the primary already");
    let backup = |n: &Node| !n.serves() && refused(&n.db, me(n) % 3 + 1).map(|r| r.0) == Some(Code::TransactionState);
    assert!(eventually(|| nodes.iter().any(backup)), "a backup refuses it");
    for (k, to) in [(2, 2), (3, 3), (4, 1)] {
        hand_to(&nodes, to);
        let member = nodes.iter().find(|n| me(n) == to).unwrap();
        assert!(eventually(|| member.serves()), "member {to} serves: {:?}", member.kept.all());
        insert(&nodes, k);
        for node in &nodes {
            assert!(eventually(|| node.rows("SELECT K FROM T ORDER BY K") == Ok(through(k))), "{:?}", node.kept.all());
        }
    }
    for node in nodes {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D1492, D1493, D1490. A fourth node added
/// to a group of three is seeded from a backup the owner took on the
/// primary and from the log the primary archived after it, by
/// REPLICATION.SEED_BACKUP and REPLICATION.SEED_ARCHIVE. It is told
/// `seeded`, agrees with the group, catches up from the group's log, and
/// installs no state, so it took no copy of the primary's files. Handed the
/// primacy, it serves and takes rows, which reach the others.
#[test]
fn a_member_seeded_from_a_backup_joins_without_a_copy() {
    let scratch = Scratch::new("replication-seeded");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(4);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports[..3]), None, &runtime, true)).collect();
    owned(&nodes);
    let (backups, archive) = (format!("dir:{}", scratch.path("backups").display()), format!("dir:{}", scratch.path("archive").display()));
    let set = [format!("SET DATABASE ARCHIVE.TARGET = '{archive}'"), "SET DATABASE ARCHIVE.MODE = 'ON'".to_owned()];
    for sql in &set {
        on_primary(&nodes, |db| db.session("OWNER").run(sql).map(drop).map_err(|e| e.code));
    }
    insert(&nodes, 2);
    on_primary(&nodes, |db| db.session("OWNER").run(&format!("BACKUP DATABASE TO '{backups}'")).map(drop).map_err(|e| e.code));
    insert(&nodes, 3);
    on_primary(&nodes, |db| db.archive_now().map(drop).map_err(|e| e.code));
    insert(&nodes, 4);
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    let grown = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members.join(","));
    on_primary(&nodes, |db| db.session("OWNER").run(&grown).map(drop).map_err(|e| e.code));
    let seeding: [(&str, &str); 2] = [(SEED_BACKUP, &backups), (SEED_ARCHIVE, &archive)];
    let fourth = start_with(&scratch, (4, &ports), (None, &runtime), (false, &seeding));
    assert!(fourth.kept.all().iter().any(|e| e.contains("Seeded")), "{:?}", fourth.kept.all());
    assert!(eventually(|| fourth.rows("SELECT K FROM T ORDER BY K") == Ok(through(4))), "{:?}", fourth.kept.all());
    nodes.push(fourth);
    hand_to(&nodes, 4);
    assert!(eventually(|| nodes[3].serves()), "{:?}", nodes[3].kept.all());
    insert(&nodes, 5);
    for node in &nodes {
        assert!(eventually(|| node.rows("SELECT K FROM T ORDER BY K") == Ok(through(5))), "{:?}", node.kept.all());
    }
    let events = nodes[3].kept.all();
    assert!(!events.iter().any(|e| e.contains("StateInstalled") || e.contains("Foreign")), "no copy taken: {events:?}");
    for node in nodes {
        node.stop();
    }
}

/// What the writer of `write_until` was told: the rows told complete, and
/// the SQLSTATE of each insert refused.
type Told = (Vec<u32>, Vec<String>);

/// Inserts rows of Y.T from 100 on, each by a request that ends its
/// transaction with it, as a client in autocommit sends it, over the
/// native protocol to the server of the node serving, each node's at its
/// place in `servers`, until `done`. A connection refused or lost is made
/// again to the node serving then.
fn write_until(nodes: &[Node], servers: &[SocketAddr], done: &AtomicBool) -> Told {
    let (mut told, mut refused) = (Vec::new(), Vec::new());
    let mut open: Option<Connection<TcpStream>> = None;
    let mut k = 100_u32;
    while !done.load(Ordering::Acquire) {
        if open.is_none() {
            let serving = nodes.iter().position(Node::serves);
            open = serving.and_then(|at| connection::connect(servers[at], "Y", &mut Trust).ok());
            if let Some(c) = open.as_mut() {
                c.set_autocommit(true);
            }
        }
        let Some(c) = open.as_mut() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        k += 1;
        match c.query(&format!("INSERT INTO T VALUES ({k})")) {
            Ok(_) => told.push(k),
            Err(f) => {
                refused.push(f.sqlstate);
                open = None;
            }
        }
    }
    (told, refused)
}

/// Verifies: [DESIGN] RULES.md D1491, D1413 [VRR §4.2]. A client in
/// autocommit inserts rows over the native protocol, a request a row, as
/// the owner hands the primacy to each member in turn. An insert racing a
/// hand-over is told complete only once its commit is durable in the
/// group, so every row told complete is held by every member after. Each
/// other insert is refused as a connection lost (SQLSTATE class 08), as a
/// commit rolled back (class 40), or as of a node that takes no change
/// (25000), and its client connects again.
/// Rows were told complete. Regression test (R-TEST-7) of a completion
/// told in place of a commit's failure.
#[test]
fn an_insert_told_complete_across_a_hand_over_is_never_lost() {
    let scratch = Scratch::new("replication-hand-over-race");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), None, &runtime, true)).collect();
    owned(&nodes);
    let servers: Vec<Running> = nodes.iter().map(|n| crate::common::start(&n.db, &[])).collect();
    let addresses: Vec<SocketAddr> = servers.iter().map(|s| s.address).collect();
    let done = AtomicBool::new(false);
    let (told, refused) = std::thread::scope(|scope| {
        let writer = scope.spawn(|| write_until(&nodes, &addresses, &done));
        for to in [2, 3, 1] {
            hand_to(&nodes, to);
            let member = nodes.iter().find(|n| me(n) == to).unwrap();
            assert!(eventually(|| member.serves()), "member {to} serves: {:?}", member.kept.all());
            std::thread::sleep(Duration::from_millis(200));
        }
        done.store(true, Ordering::Release);
        writer.join().unwrap()
    });
    assert!(!told.is_empty(), "rows told complete");
    let known = |s: &&String| s.starts_with("08") || s.starts_with("40") || s.as_str() == "25000";
    let wrong: Vec<&String> = refused.iter().filter(|s| !known(s)).collect();
    assert!(wrong.is_empty(), "refused otherwise: {wrong:?}");
    for node in &nodes {
        let holds = |rows: &Vec<String>| told.iter().all(|k| rows.contains(&k.to_string()));
        assert!(eventually(|| node.rows("SELECT K FROM T").is_ok_and(|rows| holds(&rows))), "{:?}", node.kept.all());
    }
    for server in servers {
        server.stop();
    }
    for node in nodes {
        node.stop();
    }
}
