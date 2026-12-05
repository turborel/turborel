//! A replica group killed whole under load (RULES.md D57, D3800). Three
//! `turboreld` processes make a group, and four clients commit
//! transactions of ten rows of 2,000 characters each at its primary, each
//! client keeping the first key of every transaction whose commit
//! returned. Every member is then killed outright at once while the load
//! runs, and started again from its files. The group must serve again,
//! holding every transaction a client was told committed. It is loaded and
//! killed whole a second time, and must serve again with every
//! transaction told committed in either round, never an empty database.

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use turborel_client::connection::{self, Connection, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};

/// How long a group started again is given to serve.
const PATIENCE: Duration = Duration::from_secs(180);
/// How often a test looks again while it waits.
const POLL: Duration = Duration::from_millis(100);
/// The clients loading the primary, each over a connection of its own.
const CLIENTS: usize = 4;
/// The rows of each transaction.
const ROWS: usize = 10;
/// The characters of each row's text.
const WIDTH: usize = 2000;
/// The transactions told committed, in all, after which a round kills the
/// group. They are enough that the members checkpoint and let their
/// journals go many times before the kill, as each checkpoint comes due
/// and retention keeps no more than a sixteenth of the members' small
/// memory budget (RULES.md D3306).
const ROUND_COMMITS: usize = 2500;
/// The pause between two transactions of a client, so each commits about
/// 25 a second, as the loads that found the defect did.
const PACE: Duration = Duration::from_millis(40);
/// Keys of client `c` begin at `c` times this, and of round `r` at `r`
/// times a tenth of it, so no two transactions share one.
const CLIENT_KEYS: i64 = 100_000_000;
/// The keys of a client's round, a tenth of its own.
const ROUND_KEYS: i64 = 10_000_000;

/// The SQL port and the replication port of each member, by number from 1.
struct Ports {
    sql: Vec<u16>,
    group: Vec<u16>,
}

/// A group of three processes, the command line of each, and each child.
struct Group {
    scratch: Scratch,
    lines: Vec<Vec<String>>,
    children: Vec<Child>,
    ports: Ports,
}

/// The command line of member `me` of the group at `ports`, as a first
/// start makes it with `--owner ADMIN`, under `scratch`.
fn line(scratch: &Scratch, me: usize, ports: &Ports) -> Vec<String> {
    let members: Vec<String> = ports.group.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    let settings = [
        ("SERVER.PORT", ports.sql[me - 1].to_string()),
        ("SERVER.TRUST_LOCAL", "ON".into()),
        ("SERVER.WORKERS", "4".into()),
        ("REPLICATION.REPLICA", me.to_string()),
        ("REPLICATION.MEMBERS", members.join(",")),
        ("REPLICATION.TLS", "OFF".into()),
        ("STORAGE.POOL_BYTES", "8388608".into()),
        ("MEMORY.BUDGET_BYTES", "33554432".into()),
    ];
    let mut line = vec!["--dir".to_owned(), scratch.path(&format!("node{me}")).display().to_string()];
    for (name, value) in settings {
        line.extend(["--set".to_owned(), format!("{name}={value}")]);
    }
    line.extend(["--log".to_owned(), scratch.path(&format!("node{me}.log")).display().to_string()]);
    line
}

/// The program run with `line`, as a process, its standard error kept
/// beside its log, and the owner's password given on its standard input,
/// which a first start with `--owner` reads.
fn spawn(line: &[String]) -> Child {
    let log = line.iter().skip_while(|a| *a != "--log").nth(1).unwrap();
    let errors = std::fs::OpenOptions::new().create(true).append(true).open(format!("{log}.err")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_turboreld"))
        .args(line)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(errors)
        .spawn()
        .unwrap();
    let mut given = child.stdin.take().unwrap();
    std::io::Write::write_all(&mut given, b"secret\n").unwrap();
    drop(given);
    child
}

/// Whether `done` comes true within `PATIENCE`.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if done() {
            return true;
        }
        std::thread::sleep(POLL);
    }
    done()
}

/// A connection as ADMIN to the member listening at `port`, trusted, if
/// it takes one.
fn connected(port: u16) -> Option<Connection<std::net::TcpStream>> {
    let mut c = connection::connect(("127.0.0.1", port), "ADMIN", &mut Trust).ok()?;
    c.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    Some(c)
}

/// Runs each of `sql` in turn on `c`, and says whether every one was done.
fn all_done(c: &mut Connection<std::net::TcpStream>, sql: &[&str]) -> bool {
    sql.iter().all(|s| c.query(s).is_ok_and(|o| done(&o) >= 0))
}

impl Group {
    /// Three members started new, the first given `--owner ADMIN`.
    fn start() -> Group {
        let scratch = Scratch::new("turboreld-whole-kill");
        let free = turborel_test_support::ports::ports(6);
        let ports = Ports { sql: free[..3].to_vec(), group: free[3..].to_vec() };
        for p in &free {
            turborel_test_support::ports::release(*p);
        }
        let lines: Vec<Vec<String>> = (1..=3).map(|me| line(&scratch, me, &ports)).collect();
        let children = lines
            .iter()
            .map(|l| {
                let mut first = l.clone();
                first.extend(["--owner".to_owned(), "ADMIN".to_owned()]);
                spawn(&first)
            })
            .collect();
        Group { scratch, lines, children, ports }
    }

    /// Kills every member outright, one straight after another, then waits
    /// for each to end.
    fn kill(&mut self) {
        for child in &mut self.children {
            child.kill().unwrap();
        }
        for child in &mut self.children {
            child.wait().unwrap();
        }
    }

    /// Starts every member again with the command line it was made with,
    /// without `--owner`.
    fn start_again(&mut self) {
        self.children = self.lines.iter().map(|l| spawn(l)).collect();
    }

    /// The SQL port of a member that takes a write, once one does: a row
    /// inserted and committed, its key below `marker`, a new one each try,
    /// as a try whose commit was told failed may have committed.
    fn serving(&self, marker: i64) -> Option<u16> {
        let (mut found, mut key) = (None, marker * CLIENT_KEYS);
        eventually(|| {
            found = self.ports.sql.iter().copied().find(|&port| {
                key -= 1;
                let insert = format!("INSERT INTO T VALUES ({key}, 'serving')");
                connected(port).is_some_and(|mut c| {
                    let took = all_done(&mut c, &[&insert, "COMMIT WORK"]);
                    drop(c.terminate());
                    took
                })
            });
            found.is_some()
        });
        found
    }

    /// Every member's diagnostics of its replica and its database's
    /// openings, and what it wrote to its standard error, for a test that
    /// fails.
    fn told(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for me in 1..=3 {
            let log = std::fs::read_to_string(self.scratch.path(&format!("node{me}.log"))).unwrap_or_default();
            let kept = |l: &&str| l.contains(r#""event":"replica""#) || l.contains(r#""event":"opened""#) || l.contains("failed");
            for l in log.lines().filter(kept) {
                writeln!(out, "node{me}: {}", l.chars().take(400).collect::<String>()).unwrap();
            }
            let errors = std::fs::read_to_string(self.scratch.path(&format!("node{me}.log.err"))).unwrap_or_default();
            writeln!(out, "node{me} stderr: {errors}").unwrap();
        }
        out
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        for child in &mut self.children {
            // A member killed already has nothing to kill.
            drop(child.kill());
            drop(child.wait());
        }
    }
}

/// The first keys of the transactions told committed, shared by the clients.
type Told = Arc<Mutex<Vec<i64>>>;

/// Client `client` committing transactions at the member at `port` in
/// round `round` until `stop`, each of `ROWS` rows, the first key of each
/// told committed kept in `told` and counted in `count`. It connects again
/// after a failure, as a client of a member killed does, until `stop`.
fn load(port: u16, (client, round): (usize, i64), (told, count, stop): (Told, Arc<AtomicUsize>, Arc<AtomicBool>)) {
    let text = "x".repeat(WIDTH);
    let mut next = i64::try_from(client).unwrap() * CLIENT_KEYS + round * ROUND_KEYS;
    let mut c = None;
    while !stop.load(Ordering::Relaxed) {
        if c.is_none() {
            c = connected(port);
        }
        let Some(conn) = c.as_mut() else {
            std::thread::sleep(PACE);
            continue;
        };
        let values: Vec<String> = (0..ROWS).map(|i| format!("({}, '{text}')", next + i64::try_from(i).unwrap())).collect();
        let insert = format!("INSERT INTO T VALUES {}", values.join(", "));
        let first = next;
        next += i64::try_from(ROWS).unwrap();
        if all_done(conn, &[&insert, "COMMIT WORK"]) {
            told.lock().unwrap().push(first);
            count.fetch_add(1, Ordering::Relaxed);
        } else {
            c = None;
        }
        std::thread::sleep(PACE);
    }
}

/// Loads the member at `port` from `CLIENTS` clients in round `round`
/// until `ROUND_COMMITS` more transactions are told committed, then kills
/// the whole group while they still run. The first keys told committed are
/// added to `told`.
fn load_then_kill(group: &mut Group, port: u16, round: i64, told: &Told) {
    let (count, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let clients: Vec<_> = (1..=CLIENTS)
        .map(|client| {
            let shared = (Arc::clone(told), Arc::clone(&count), Arc::clone(&stop));
            std::thread::spawn(move || load(port, (client, round), shared))
        })
        .collect();
    let loaded = eventually(|| count.load(Ordering::Relaxed) >= ROUND_COMMITS);
    group.kill();
    stop.store(true, Ordering::Relaxed);
    for client in clients {
        client.join().unwrap();
    }
    assert!(loaded, "the clients committed {ROUND_COMMITS} transactions: {}\n{}", count.load(Ordering::Relaxed), group.told());
}

/// Checks that the member at `port` holds the first key of every
/// transaction in `told`, and so each whole.
fn holds_all(group: &Group, port: u16, told: &Told) {
    let mut c = connected(port).unwrap();
    let held: std::collections::BTreeSet<i64> = c
        .query("SELECT ID FROM T")
        .map_or_else(|e| panic!("T is read at the primary: {e:?}\n{}", group.told()), |o| rows(&o))
        .iter()
        .map(|r| r.parse().unwrap())
        .collect();
    drop(c.terminate());
    let told = told.lock().unwrap();
    let lost: Vec<i64> =
        told.iter().copied().filter(|first| (0..ROWS).any(|i| !held.contains(&(first + i64::try_from(i).unwrap())))).collect();
    assert!(
        lost.is_empty(),
        "{} of {} transactions told committed are lost, the first {:?}; the primary holds {} rows\n{}",
        lost.len(),
        told.len(),
        &lost[..lost.len().min(10)],
        held.len(),
        group.told()
    );
}

/// Verifies: [EXTENSION] RULES.md D57, D3800, D3801, D3802, D3803, D3804. A group of
/// three processes loaded by four clients is killed whole, every member
/// outright at once, while its clients commit. Started again from its
/// files, it serves again, and its primary holds every transaction a
/// client was told committed. Loaded and killed whole a second time, it
/// serves again holding every transaction told committed in both rounds.
/// Regression test (R-TEST-7). Started again a second time, the group
/// never served. Each member's journal, opened again, read a retention
/// written after the first record a later one kept as the journal begun
/// again, so it began past what its database held. Transactions told
/// committed were gone from every member, and each member's export ended
/// before its own journal began, so none was served.
#[test]
fn a_group_killed_whole_under_load_serves_again_with_every_commit() {
    let mut group = Group::start();
    let first = group.ports.sql[0];
    let created = eventually(|| {
        connected(first).is_some_and(|mut c| {
            let made = all_done(
                &mut c,
                &["CREATE SCHEMA AUTHORIZATION ADMIN CREATE TABLE T (ID INTEGER PRIMARY KEY, F VARCHAR(2000) NOT NULL)", "COMMIT WORK"],
            );
            drop(c.terminate());
            made
        })
    });
    assert!(created, "the first member serves and makes T\n{}", group.told());
    let told: Told = Arc::new(Mutex::new(Vec::new()));
    load_then_kill(&mut group, first, 1, &told);
    std::thread::sleep(Duration::from_secs(1));
    group.start_again();
    let primary = group.serving(-1).unwrap_or_else(|| panic!("a member serves after the first kill\n{}", group.told()));
    holds_all(&group, primary, &told);

    load_then_kill(&mut group, primary, 2, &told);
    std::thread::sleep(Duration::from_secs(1));
    group.start_again();
    let primary = group.serving(-2).unwrap_or_else(|| panic!("a member serves after the second kill\n{}", group.told()));
    holds_all(&group, primary, &told);
}
