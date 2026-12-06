//! The program as a node of a replica group (RULES.md D57). Three
//! `turboreld`s on one machine, each its database's replica, link over TCP
//! with mutual TLS, each told the group is new by `--owner`. The first
//! serves, and the others hold what it commits. `--owner` makes the owner
//! once a node serves. With the first stopped, a backup takes over. Run
//! again, the first follows. Its diagnostics tell its replica's life. A
//! command on a replicated database's directory is refused.

use std::time::{Duration, Instant};

use turborel_client::Failure;
use turborel_client::connection::{self, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};
use turborel_test_support::tls::pki;
use turboreld::{Command, UserCommand};

use crate::program::{Running, config, running};

/// How long a node is given to serve, or a backup to hold what the primary
/// does.
const PATIENCE: Duration = Duration::from_secs(30);
/// How often a test looks again while it waits.
const POLL: Duration = Duration::from_millis(20);

/// Whether `done` comes true within `PATIENCE`.
pub(crate) fn eventually(done: impl FnMut() -> bool) -> bool {
    let mut done = done;
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if done() {
            return true;
        }
        std::thread::sleep(POLL);
    }
    done()
}

/// The command line of member `me` of the group at `ports`, its database
/// under `scratch`, secured by `pki`, its diagnostics in its own log.
pub(crate) fn line(scratch: &Scratch, (me, ports): (usize, &[u16]), pki: &turborel_test_support::tls::Pki) -> Vec<String> {
    let members: Vec<(usize, u16)> = ports.iter().enumerate().map(|(n, &p)| (n + 1, p)).collect();
    member_line(scratch, (me, &members), pki)
}

/// The command line of member `me` of the group of `members`, each its
/// number and port, its database under `scratch`, secured by `pki`, its
/// diagnostics in its own log. Its port stays held until its node is
/// about to start (`release_own`).
pub(crate) fn member_line(
    scratch: &Scratch,
    (me, members): (usize, &[(usize, u16)]),
    pki: &turborel_test_support::tls::Pki,
) -> Vec<String> {
    let members: Vec<String> = members.iter().map(|(n, p)| format!("{n}=localhost:{p}")).collect();
    let set = |name: &str, value: String| vec!["--set".to_owned(), format!("{name}={value}")];
    let mut line = vec!["--dir".to_owned(), scratch.path(&format!("node{me}")).display().to_string()];
    line.extend(set("SERVER.PORT", "0".into()));
    line.extend(set("SERVER.TRUST_LOCAL", "ON".into()));
    line.extend(set("SERVER.WORKERS", "2".into()));
    line.extend(set("SERVER.TLS_CERTIFICATE", pki.chain.display().to_string()));
    line.extend(set("SERVER.TLS_KEY", pki.key.display().to_string()));
    line.extend(set("REPLICATION.REPLICA", me.to_string()));
    line.extend(set("REPLICATION.MEMBERS", members.join(",")));
    line.extend(set("REPLICATION.CA", pki.authority.display().to_string()));
    // Ticks slow enough that a backup under a test runner's load, three
    // programs on one machine, does not give its primary up for want of a
    // heartbeat. A view change would move the service, and the owner, off
    // the first node.
    line.extend(set("REPLICATION.TICK_MS", "50".into()));
    line.extend(["--log".to_owned(), scratch.path(&format!("node{me}.log")).display().to_string()]);
    line
}

/// Lets go of the port of the member the command line `line` names, if it
/// names one, as its node is about to start and listen there (RULES.md
/// D3230). Let go as the line was made, the port was free for as long as
/// the test took to start the node, and under load a port another test
/// process held next took it, so the node failed with "Address already in
/// use". A line naming no member lets go of nothing, and a node made a
/// member in place lets go of its port before the change that makes it
/// listen there.
pub(crate) fn release_own(line: &[String]) {
    let setting = |name: &str| line.iter().find_map(|word| word.strip_prefix(name)).map(str::to_owned);
    let (Some(me), Some(members)) = (setting("REPLICATION.REPLICA="), setting("REPLICATION.MEMBERS=")) else { return };
    let own = members.split(',').find_map(|member| member.strip_prefix(&format!("{me}="))?.rsplit_once(':')?.1.parse().ok());
    own.into_iter().for_each(turborel_test_support::ports::release);
}

/// The SQLCODE of a node's refusal of a login while its database is
/// opened again in place (RULES.md D1413, D1427).
const REOPENING_SQLCODE: i32 = -919;
/// Its SQLSTATE, which no other refusal has (RULES.md D2918).
const REOPENING_SQLSTATE: &str = "08T02";

/// Whether `failure` is a node's refusal of a login while its database is
/// opened again, as it starts, is deposed or is taken out, or was opened
/// again while the login was checked. It passes once the database is
/// open, and a client connects again (RULES.md D1413, D1427, D2917, D2918).
fn reopening(failure: &Failure) -> bool {
    failure.sqlcode == REOPENING_SQLCODE && failure.sqlstate == REOPENING_SQLSTATE
}

/// \[DESIGN\] What `attempt`, a login, gives once it is not refused for a
/// reopen (RULES.md D2917). A refusal for a reopen is made again each 20
/// ms, as `eventually` polls, for at most `PATIENCE`: a node is opened
/// again in place as it starts or is deposed, applying what its group
/// committed past its checkpoint, a step of the group that bound already
/// covers. Any other outcome is given at once, the last refusal past the
/// bound.
pub(crate) fn past_reopen<T>(mut attempt: impl FnMut() -> connection::Result<T>) -> connection::Result<T> {
    let began = Instant::now();
    loop {
        let outcome = attempt();
        let again = outcome.as_ref().err().is_some_and(reopening) && began.elapsed() < PATIENCE;
        if !again {
            return outcome;
        }
        std::thread::sleep(POLL);
    }
}

/// A connection to the node at `running`, as `user`, trusted, once its
/// database is not being opened again.
pub(crate) fn connect(running: &Running, user: &str) -> connection::Connection<std::net::TcpStream> {
    let at: std::net::SocketAddr = running.0[0].parse().unwrap();
    past_reopen(|| connection::connect(at, user, &mut Trust)).unwrap()
}

/// Runs `sql` at `running` as X until it is done, and says whether it was
/// within `PATIENCE`. A node not serving refuses it meanwhile (SQLCODE
/// -917).
pub(crate) fn done_at(running: &Running, sql: &str) -> bool {
    eventually(|| {
        let mut c = connect(running, "X");
        let outcome = c.query(sql);
        drop(c.terminate());
        outcome.is_ok_and(|o| done(&o) == 0)
    })
}

/// What every node's diagnostics log told of its replica, for a test that
/// fails to say why a view changed.
fn told(scratch: &Scratch) -> String {
    let mut lines = Vec::new();
    for n in 1..=3 {
        let log = std::fs::read_to_string(scratch.path(&format!("node{n}.log"))).unwrap_or_default();
        lines.extend(log.lines().filter(|l| l.contains(r#""event":"replica""#)).map(|l| format!("node{n}: {l}")));
    }
    lines.join("\n")
}

/// The rows of `sql` at `running`, as `user`.
pub(crate) fn rows_at(running: &Running, user: &str, sql: &str) -> Vec<String> {
    let mut c = connect(running, user);
    let found = c.query(sql).map(|o| rows(&o)).unwrap_or_default();
    drop(c.terminate());
    found
}

/// Verifies: [EXTENSION] RULES.md D57. Three programs, each a member, each
/// given `--owner` as the group is new, link over mutual TLS. The first
/// serves, and `--owner` makes the owner once it does. The rows it commits
/// are read at the backups, which refuse writes. The owner sees
/// INFORMATION_SCHEMA.REPLICAS. With the first stopped, a backup serves
/// the next view. Run again, the first holds every row and is a backup.
/// The diagnostics log tells the replica's life. `user list` on a
/// replicated database's directory is refused.
#[test]
fn programs_replicate_a_database() {
    let scratch = Scratch::new("turboreld-replication");
    let pki = pki("turboreld-replication-pki");
    let ports = turborel_test_support::ports::ports(3);
    let lines: Vec<Vec<String>> = (1..=3).map(|me| line(&scratch, (me, &ports), &pki)).collect();
    // A new group, each node told so by `--owner`.
    let with_owner = |l: &Vec<String>| {
        let mut node = config(l);
        node.owner = Some(turboreld::Owner { name: "OWNER".into(), password: Some("secret".into()) });
        running(node)
    };
    let mut nodes: Vec<Running> = lines.iter().map(with_owner).collect();
    assert!(done_at(&nodes[0], "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"), "the first serves");
    assert!(done_at(&nodes[0], "INSERT INTO T VALUES (1), (2)"));
    assert!(done_at(&nodes[0], "COMMIT WORK"));
    for backup in &nodes[1..] {
        assert!(eventually(|| rows_at(backup, "X", "SELECT K FROM T ORDER BY K") == ["1", "2"]));
        let mut c = connect(backup, "X");
        let refused = c.query("INSERT INTO T VALUES (9)").err().map(|e| e.sqlcode);
        assert_eq!(refused, Some(-917), "a backup refuses a write; the replicas told:\n{}", told(&scratch));
        drop(c.terminate());
    }
    let shown = "SELECT MEMBER, IS_SELF, ROLE FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    let mut seen = Vec::new();
    let agreed = eventually(|| {
        seen = rows_at(&nodes[0], "OWNER", shown);
        seen == ["1,YES,PRIMARY", "2,NO,BACKUP", "3,NO,BACKUP"]
    });
    assert!(agreed, "the owner made as it served; seen {seen:?}; the replicas told:\n{}", told(&scratch));

    let (_, stop, thread) = nodes.remove(0);
    stop.send(()).unwrap();
    thread.join().unwrap().unwrap();
    let log = std::fs::read_to_string(scratch.path("node1.log")).unwrap();
    assert!(log.contains(r#""event":"replica","change":"serving","view":0"#), "{log}");
    assert!(log.contains(r#""change":"connected","member":2"#), "{log}");
    let serving = eventually(|| nodes.iter().any(|n| done_at_once(n, "INSERT INTO T VALUES (3)")));
    assert!(serving, "a backup serves the next view");
    let primary = nodes
        .iter()
        .find(|n| {
            rows_at(n, "OWNER", "SELECT MEMBER FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'YES' AND ROLE = 'PRIMARY'").len() == 1
        })
        .unwrap();
    assert!(done_at(primary, "COMMIT WORK"));
    let again = running(config(&lines[0]));
    assert!(eventually(|| rows_at(&again, "X", "SELECT K FROM T ORDER BY K") == ["1", "2", "3"]), "the first follows again");
    assert_eq!(rows_at(&again, "OWNER", "SELECT ROLE FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'YES'"), ["BACKUP"]);
    for (_, stop, thread) in nodes.into_iter().chain([again]) {
        stop.send(()).unwrap();
        thread.join().unwrap().unwrap();
    }

    let mut offline = lines[0].clone();
    offline.push("user".into());
    offline.push("list".into());
    let Command::User(config, UserCommand::List) = turboreld::parse(&offline).unwrap() else { panic!("user list") };
    let refused = turboreld::run_user(&config, &UserCommand::List, (&mut std::io::empty(), &mut Vec::new())).unwrap_err();
    assert!(refused.contains("replicated"), "{refused}");
}

/// Whether `sql` is done at `running` now, as X, in a transaction of its
/// own connection kept open. A node serving takes it.
pub(crate) fn done_at_once(running: &Running, sql: &str) -> bool {
    let mut c = connect(running, "X");
    let outcome = c.query(sql);
    let taken = outcome.is_ok_and(|o| done(&o) == 0);
    if taken {
        drop(c.query("COMMIT WORK"));
    }
    drop(c.terminate());
    taken
}
