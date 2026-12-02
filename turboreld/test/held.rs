//! The node's hold on a database served by the program (RULES.md D2485,
//! D2486). Given by its configuration file, it holds from the start, and a
//! restart without it lifts it. In a group of replicas each member holds
//! as its own node's setting says. A backup held REFUSED and promoted
//! turns its clients away, while the group's links, and the backups of a
//! user granted BACKUP, go on.

use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows, state};
use turborel_test_support::tls::pki;

use crate::program::{Running, config, running};

/// What the operator tells a client held out.
const TOLD: &str = "the database is moving, call support";

/// How long a group is given to agree.
const PATIENCE: Duration = Duration::from_secs(30);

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

/// Where `node` listens.
fn address(node: &Running) -> SocketAddr {
    node.0[0].parse().unwrap()
}

/// The SQLSTATE a login as `user` at `node` is refused with, or none if
/// it is taken.
fn refusal(node: &Running, user: &str) -> Option<String> {
    match connection::connect(address(node), user, &mut Trust) {
        Ok(c) => {
            drop(c.terminate());
            None
        }
        Err(failure) => {
            assert!(failure.sqlstate != "08T01" || failure.message.contains(TOLD), "{}", failure.message);
            Some(state(&failure).0.to_owned())
        }
    }
}

/// The rows of `sql` at `node`, as `user`, or none if refused.
fn rows_at(node: &Running, user: &str, sql: &str) -> Vec<String> {
    let Ok(mut c) = connection::connect(address(node), user, &mut Trust) else { return Vec::new() };
    let found = c.query(sql).map(|o| rows(&o)).unwrap_or_default();
    drop(c.query("COMMIT"));
    drop(c.terminate());
    found
}

/// Whether `sql` is done at `node` as `user`, and committed.
fn done_at(node: &Running, user: &str, sql: &str) -> bool {
    let Ok(mut c) = connection::connect(address(node), user, &mut Trust) else { return false };
    let taken = c.query(sql).is_ok_and(|o| done(&o) == 0) && c.query("COMMIT").is_ok();
    drop(c.terminate());
    taken
}

/// Stops `node` and waits for its program to end.
fn stopped(node: Running) {
    let (_, stop, thread) = node;
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
}

/// The words of a command line, as given.
fn words(line: &[&str]) -> Vec<String> {
    line.iter().map(|w| (*w).to_owned()).collect()
}

/// Verifies: [EXTENSION] RULES.md D2485, D2486. A configuration file that
/// holds the database REFUSED holds it from the start, so a login is
/// refused with SQLSTATE 08T01 and the file's message. Started again
/// without the file, the hold, kept nowhere, is gone and logins are taken.
#[test]
fn a_hold_given_by_the_file_holds_until_a_restart_without_it() {
    let scratch = Scratch::new("turboreld-held-restart");
    let file = scratch.path("held.toml");
    std::fs::write(&file, format!("[DATABASE]\nHOLD = 'REFUSED'\nHOLD_MESSAGE = '{TOLD}'\n")).unwrap();
    let (dir, file) = (scratch.path("db").display().to_string(), file.display().to_string());
    let base = ["--dir", &dir, "--set", "SERVER.PORT=0", "--set", "SERVER.TRUST_LOCAL=ON"];
    let mut held = words(&base);
    held.extend(words(&["--config", &file]));
    let node = running(config(&held));
    assert_eq!(refusal(&node, "X"), Some("08T01".to_owned()));
    stopped(node);
    let node = running(config(&words(&base)));
    assert_eq!(refusal(&node, "X"), None, "lifted by a restart without it");
    stopped(node);
}

/// The command line of member `me` of the group at `ports`, under
/// `scratch`, secured by `pki`, held REFUSED if `held`.
fn member(scratch: &Scratch, (me, ports): (usize, &[u16]), pki: &turborel_test_support::tls::Pki, held: bool) -> Vec<String> {
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    let mut line = words(&["--dir", &scratch.path(&format!("node{me}")).display().to_string()]);
    let mut set = |name: &str, value: String| line.extend(["--set".to_owned(), format!("{name}={value}")]);
    set("SERVER.PORT", "0".into());
    set("SERVER.TRUST_LOCAL", "ON".into());
    set("SERVER.TLS_CERTIFICATE", pki.chain.display().to_string());
    set("SERVER.TLS_KEY", pki.key.display().to_string());
    set("REPLICATION.REPLICA", me.to_string());
    set("REPLICATION.MEMBERS", members.join(","));
    set("REPLICATION.CA", pki.authority.display().to_string());
    set("REPLICATION.TICK_MS", "50".into());
    if held {
        set("DATABASE.HOLD", "REFUSED".into());
        set("DATABASE.HOLD_MESSAGE", TOLD.into());
    }
    line
}

/// Verifies: [EXTENSION] RULES.md D2485, D2486, D57. In a group of three,
/// member 2 alone is held REFUSED by its own node's setting. It refuses
/// its clients with SQLSTATE 08T01 while the others take theirs. With the
/// first stopped, member 2, the next view's primary, is promoted through
/// its links to member 3, which the hold leaves be. Promoted, it is held
/// as its own setting says, refusing X, while a user granted the owner's
/// BACKUP logs in to it and takes a restore point.
#[test]
fn a_backup_promoted_while_held_is_held_by_its_own_node() {
    let scratch = Scratch::new("turboreld-held-group");
    let pki = pki("turboreld-held-pki");
    let taken: Vec<TcpListener> = (0..3).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let ports: Vec<u16> = taken.iter().map(|l| l.local_addr().unwrap().port()).collect();
    drop(taken);
    let mut nodes: Vec<Running> = (1..=3)
        .map(|me| {
            let mut node = config(&member(&scratch, (me, &ports), &pki, me == 2));
            node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
            running(node)
        })
        .collect();
    assert!(eventually(|| done_at(&nodes[0], "OWNER", "CREATE USER B WITH PASSWORD 'b'")), "the first serves and makes B");
    assert!(done_at(&nodes[0], "OWNER", "CREATE ROLE BACKUP") && done_at(&nodes[0], "OWNER", "GRANT BACKUP TO B"));
    assert_eq!((refusal(&nodes[0], "X"), refusal(&nodes[2], "X")), (None, None), "members not held");
    assert_eq!(refusal(&nodes[1], "X"), Some("08T01".to_owned()), "member 2 held by its own setting");
    stopped(nodes.remove(0));
    let primary = "SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS WHERE ROLE = 'PRIMARY'";
    assert!(eventually(|| rows_at(&nodes[1], "OWNER", primary) == ["2"]), "member 2 promoted over its links");
    assert_eq!(refusal(&nodes[0], "X"), Some("08T01".to_owned()), "held as its own node says");
    assert!(eventually(|| done_at(&nodes[0], "B", "CREATE RESTORE POINT HELD")), "BACKUP's holder goes on");
    for node in nodes {
        stopped(node);
    }
}
