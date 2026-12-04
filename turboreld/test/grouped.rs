//! A running program's database made a group of three in place, its
//! clients connecting again to the same address (RULES.md D2930, D2932).
//! The first `turboreld` is started as itself, given its links' TLS but no
//! replica. ALTER DATABASE REPLICATION MEMBERS, run by its owner, makes it
//! the first member of two, and run again of three, a program joining
//! each time. Stopped and started
//! again with its first command line, naming no replica, it is the first
//! member still, as its directory names it. A program made a group in
//! place is taken out by `alone` though its command line names no replica,
//! and grows back from there (RULES.md D2937).

use std::net::TcpListener;

use turborel_test_support::Scratch;
use turborel_test_support::tls::pki;
use turboreld::Command;

use crate::program::{Running, config, running};
use crate::replication::{connect, done_at, eventually, line, member_line, rows_at};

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

/// Runs `sql`, a change of members, at `running` as OWNER until it is
/// done or answered as a connection lost, its outcome unknown (SQLSTATE
/// 08006, RULES.md D2938), a node not yet serving refusing it meanwhile.
/// Answered so it is not asked again, as the group may hold it.
fn owned(running: &Running, sql: &str) -> bool {
    eventually(|| {
        let mut owner = connect(running, "OWNER");
        let ran = owner.query(sql);
        drop(owner.terminate());
        ran.is_ok() || ran.is_err_and(|failure| failure.sqlstate == LOST)
    })
}

/// The SQLSTATE of a connection lost.
const LOST: &str = "08006";

/// Verifies: [EXTENSION] RULES.md D2930, D2932, D2933, D2935. A program
/// serving its database as itself, with rows and a client connected, is
/// made a group of two by its owner's ALTER DATABASE REPLICATION MEMBERS,
/// which returns. The client's connection is ended. A program started as
/// member 2 joins, and the client connects again to the same address and
/// reads every row. The owner adds member 3, and a program started as it
/// joins. Both hold every row, one written after too, and REPLICAS shows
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
    let first_line = alone(&line(&scratch, (1, &ports), &pki));
    let mut first = config(&first_line);
    first.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let first = running(first);
    assert!(done_at(&first, "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"));
    let mut client = connect(&first, "X");
    client.query("INSERT INTO T VALUES (1), (2)").unwrap();
    client.query("COMMIT WORK").unwrap();
    let members = |n: usize| ports[..n].iter().enumerate().map(|(k, p)| format!("{}=localhost:{p}", k + 1)).collect::<Vec<_>>().join(",");
    let mut owner = connect(&first, "OWNER");
    owner.query(&format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(2))).unwrap();
    drop(owner.terminate());
    assert!(client.query("SELECT K FROM T").is_err(), "the client's session ended with its service");
    drop(client.terminate());

    let mut others = vec![running(config(&line(&scratch, (2, &ports[..2]), &pki)))];
    let read = "SELECT K FROM T ORDER BY K";
    assert!(eventually(|| rows_at(&first, "X", read) == ["1", "2"]), "connected again to the same address");
    assert!(owned(&first, &format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(3))));
    others.push(running(config(&line(&scratch, (3, &ports), &pki))));
    assert!(done_at(&first, "INSERT INTO T VALUES (3)") && done_at(&first, "COMMIT WORK"));
    for other in &others {
        assert!(eventually(|| rows_at(other, "X", read) == ["1", "2", "3"]));
    }
    let shown = "SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    assert!(eventually(|| rows_at(&first, "OWNER", shown) == ["1", "2", "3"]));

    stop(first);
    let again = running(config(&first_line));
    assert!(eventually(|| rows_at(&again, "X", read) == ["1", "2", "3"]), "the first member again");
    assert!(eventually(|| rows_at(&again, "OWNER", shown) == ["1", "2", "3"]));
    for node in others.into_iter().chain([again]) {
        stop(node);
    }
}

/// Runs `turboreld alone` on the directory of the program of `line`.
fn taken_out(line: &[String]) -> Result<(), String> {
    let mut offline = line.to_vec();
    offline.push("alone".to_owned());
    let Command::Alone(config) = turboreld::parse(&offline).unwrap() else { panic!("alone") };
    turboreld::run_alone(&config, &mut Vec::new())
}

/// Verifies: [DESIGN] RULES.md D2914, D2935, D2937. A program made a group
/// of two in place, with rows, is stopped with its other member. `alone`
/// on its directory, its command line naming no replica, asks it to start
/// as a group of one, as its directory names its member. Started again
/// with that line it serves alone, holding every row, and takes a write.
/// Naming three members at once is refused, as two would join together. It
/// grows back to two, member 3 joining and holding every row.
#[test]
fn a_program_made_a_group_in_place_is_taken_out_and_grows_back() {
    let scratch = Scratch::new("turboreld-grouped-out");
    let pki = pki("turboreld-grouped-out-pki");
    let held: Vec<TcpListener> = (0..4).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let ports: Vec<u16> = held.iter().map(|l| l.local_addr().unwrap().port()).collect();
    drop(held);
    let first_line = alone(&line(&scratch, (1, &ports[..2]), &pki));
    let mut first = config(&first_line);
    first.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
    let first = running(first);
    assert!(done_at(&first, "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"));
    assert!(done_at(&first, "INSERT INTO X.T VALUES (1), (2)") && done_at(&first, "COMMIT WORK"));
    let named = |m: &[(usize, u16)]| m.iter().map(|(n, p)| format!("{n}=localhost:{p}")).collect::<Vec<_>>().join(",");
    let two = [(1, ports[0]), (2, ports[1])];
    let mut owner = connect(&first, "OWNER");
    owner.query(&format!("ALTER DATABASE REPLICATION MEMBERS '{}'", named(&two))).unwrap();
    drop(owner.terminate());
    let second = running(config(&line(&scratch, (2, &ports[..2]), &pki)));
    let read = "SELECT K FROM T ORDER BY K";
    assert!(eventually(|| rows_at(&second, "X", read) == ["1", "2"]), "member 2 joined");
    stop(second);
    stop(first);

    taken_out(&first_line).unwrap();
    let again = running(config(&first_line));
    assert!(eventually(|| rows_at(&again, "X", read) == ["1", "2"]), "the group of one holds every row");
    assert!(done_at(&again, "INSERT INTO X.T VALUES (3)") && done_at(&again, "COMMIT WORK"));
    let three = [(1, ports[0]), (3, ports[2]), (4, ports[3])];
    assert!(!owned_once(&again, &format!("ALTER DATABASE REPLICATION MEMBERS '{}'", named(&three))), "two may not join at once");
    let back = [(1, ports[0]), (3, ports[2])];
    assert!(owned(&again, &format!("ALTER DATABASE REPLICATION MEMBERS '{}'", named(&back))));
    let third = running(config(&member_line(&scratch, (3, &back), &pki)));
    assert!(eventually(|| rows_at(&third, "X", read) == ["1", "2", "3"]), "member 3 joined");
    stop(third);
    stop(again);
}

/// Runs `sql` at `running` as OWNER once, and says whether it was done.
fn owned_once(running: &Running, sql: &str) -> bool {
    let mut owner = connect(running, "OWNER");
    let done = owner.query(sql).is_ok();
    drop(owner.terminate());
    done
}
