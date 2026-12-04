//! A running program's database made a group of three in place, its
//! clients connecting again to the same address (RULES.md D2930, D2932).
//! The first `turboreld` is started as itself, given its links' TLS but no
//! replica. ALTER DATABASE REPLICATION MEMBERS, run by its owner, makes it
//! the first member, and two more programs join it. Stopped and started
//! again with its first command line, naming no replica, it is the first
//! member still, as its directory names it.

use std::net::TcpListener;

use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;

use crate::program::{Running, config, running};
use crate::replication::{connect, done_at, eventually, line, rows_at};

/// The command line of `line` without the settings naming a replica, so
/// its database is opened as itself.
fn alone(line: &[String]) -> Vec<String> {
    let names_replica = |set: &str| set.starts_with("REPLICATION.REPLICA=") || set.starts_with("REPLICATION.MEMBERS=");
    let mut kept = Vec::new();
    let mut at = 0;
    while at < line.len() {
        if line[at] == "--set" && line.get(at + 1).is_some_and(|set| names_replica(set)) {
            at += 2;
        } else {
            kept.push(line[at].clone());
            at += 1;
        }
    }
    kept
}

/// Stops the program `node`.
fn stop(node: Running) {
    let (_, stop, thread) = node;
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2930, D2932, D2933. A program serving
/// its database as itself, with rows and a client connected, is made a
/// group of three by its owner's ALTER DATABASE REPLICATION MEMBERS, which
/// returns. The client's connection is ended, and it connects again to the
/// same address and reads every row. Two programs started as the other
/// members join and hold every row, one written after too. REPLICAS shows
/// the three. The first, stopped, and started again with the command line
/// it was first given, which names no replica, rejoins as the first member
/// and holds every row.
#[test]
fn a_program_grows_to_three_and_its_clients_connect_again() {
    let scratch = Scratch::new("turboreld-grouped");
    let pki = pki("turboreld-grouped-pki");
    let held: Vec<TcpListener> = (0..3).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let ports: Vec<u16> = held.iter().map(|l| l.local_addr().unwrap().port()).collect();
    drop(held);
    let lines: Vec<Vec<String>> = (1..=3).map(|me| line(&scratch, (me, &ports), &pki)).collect();
    let mut first = config(&alone(&lines[0]));
    first.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let first = running(first);
    assert!(done_at(&first, "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"));
    let mut client = connect(&first, "X");
    client.query("INSERT INTO T VALUES (1), (2)").unwrap();
    client.query("COMMIT WORK").unwrap();
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    let mut owner = connect(&first, "OWNER");
    owner.query(&format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members.join(","))).unwrap();
    drop(owner.terminate());
    assert!(client.query("SELECT K FROM T").is_err(), "the client's session ended with its service");
    drop(client.terminate());
    assert_eq!(rows_at(&first, "X", "SELECT K FROM T ORDER BY K"), ["1", "2"], "connected again to the same address");

    let others: Vec<Running> = lines[1..].iter().map(|l| running(config(l))).collect();
    assert!(done_at(&first, "INSERT INTO T VALUES (3)") && done_at(&first, "COMMIT WORK"));
    for other in &others {
        assert!(eventually(|| rows_at(other, "X", "SELECT K FROM T ORDER BY K") == ["1", "2", "3"]));
    }
    let shown = "SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    assert!(eventually(|| rows_at(&first, "OWNER", shown) == ["1", "2", "3"]));

    stop(first);
    let again = running(config(&alone(&lines[0])));
    assert!(eventually(|| rows_at(&again, "X", "SELECT K FROM T ORDER BY K") == ["1", "2", "3"]), "the first member again");
    assert!(eventually(|| rows_at(&again, "OWNER", shown) == ["1", "2", "3"]));
    for node in others.into_iter().chain([again]) {
        stop(node);
    }
}
