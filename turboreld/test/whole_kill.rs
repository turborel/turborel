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

/// The buffer pool's bytes and the memory budget's of each member.
type Sizes = (&'static str, &'static str);

/// The sizes the first test runs with, small, so the members checkpoint and
/// let their journals go often.
const SMALL: Sizes = ("8388608", "33554432");

/// The command line of member `me` of the group at `ports`, as a first
/// start makes it with `--owner ADMIN`, under `scratch`, its pool and
/// budget `sizes`.
fn line(scratch: &Scratch, me: usize, ports: &Ports, (pool, budget): Sizes) -> Vec<String> {
    let members: Vec<String> = ports.group.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    let settings = [
        ("SERVER.PORT", ports.sql[me - 1].to_string()),
        ("SERVER.TRUST_LOCAL", "ON".into()),
        ("SERVER.WORKERS", "4".into()),
        ("REPLICATION.REPLICA", me.to_string()),
        ("REPLICATION.MEMBERS", members.join(",")),
        ("REPLICATION.TLS", "OFF".into()),
        ("STORAGE.POOL_BYTES", pool.into()),
        ("MEMORY.BUDGET_BYTES", budget.into()),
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
    /// Three members started new, each given `--owner ADMIN` and
    /// `sizes`.
    fn start(sizes: Sizes) -> Group {
        let scratch = Scratch::new("turboreld-whole-kill");
        let free = turborel_test_support::ports::ports(6);
        let ports = Ports { sql: free[..3].to_vec(), group: free[3..].to_vec() };
        for p in &free {
            turborel_test_support::ports::release(*p);
        }
        let lines: Vec<Vec<String>> = (1..=3).map(|me| line(&scratch, me, &ports, sizes)).collect();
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

/// Client `client` committing transactions in round `round` until `stop`,
/// first at the member of `ports` at `at`, each of `ROWS` rows, the first
/// key of each told committed kept in `told` and counted in `count`. After
/// a failure it connects again to the next member, as a client of a member
/// killed or no longer primary does, so it follows the primary a view
/// change under load moves (RULES.md D57).
fn load(
    (ports, mut at): (Vec<u16>, usize),
    (client, round): (usize, i64),
    (told, count, stop): (Told, Arc<AtomicUsize>, Arc<AtomicBool>),
) {
    let text = "x".repeat(WIDTH);
    let mut next = i64::try_from(client).unwrap() * CLIENT_KEYS + round * ROUND_KEYS;
    let mut c = None;
    while !stop.load(Ordering::Relaxed) {
        if c.is_none() {
            c = connected(ports[at]);
        }
        let Some(conn) = c.as_mut() else {
            at = (at + 1) % ports.len();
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
            at = (at + 1) % ports.len();
        }
        std::thread::sleep(PACE);
    }
}

/// Loads the group from `CLIENTS` clients in round `round`, first at the
/// member at `port` and then at whichever member serves, until
/// `ROUND_COMMITS` more transactions are told committed, then kills
/// the whole group while they still run. The first keys told committed are
/// added to `told`.
fn load_then_kill(group: &mut Group, port: u16, round: i64, told: &Told) {
    let (count, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let clients: Vec<_> = (1..=CLIENTS)
        .map(|client| {
            let shared = (Arc::clone(told), Arc::clone(&count), Arc::clone(&stop));
            let at = group.ports.sql.iter().position(|&p| p == port).unwrap();
            let ports = (group.ports.sql.clone(), at);
            std::thread::spawn(move || load(ports, (client, round), shared))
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

/// Makes T at whichever member serves, the first unless a view change
/// under load moved its service, and gives that member's SQL port.
fn made_table(group: &Group) -> u16 {
    let mut made_at = None;
    let created = eventually(|| {
        made_at = group.ports.sql.iter().copied().find(|&port| made_at_member(port));
        made_at.is_some()
    });
    assert!(created, "a member serves and makes T\n{}", group.told());
    made_at.unwrap()
}

/// Whether the member at `port` made T, or holds it already, as after a
/// CREATE whose outcome a view change left unknown.
fn made_at_member(port: u16) -> bool {
    let create = "CREATE SCHEMA AUTHORIZATION ADMIN CREATE TABLE T (ID INTEGER PRIMARY KEY, F VARCHAR(2000) NOT NULL)";
    let made = connected(port).is_some_and(|mut c| {
        let made = all_done(&mut c, &[create, "COMMIT WORK"]);
        drop(c.terminate());
        made
    });
    made || held_keys(port).is_some()
}

/// The keys of T the member at `port` holds, if it answers a read.
fn held_keys(port: u16) -> Option<std::collections::BTreeSet<i64>> {
    let mut c = connected(port)?;
    let read = c.query("SELECT ID FROM T").ok().map(|o| rows(&o).iter().map(|r| r.parse().unwrap()).collect());
    drop(c.terminate());
    read
}

/// The first keys of `told` whose transaction `held` lacks a row of.
fn lacking(told: &Told, held: &std::collections::BTreeSet<i64>) -> Vec<i64> {
    let told = told.lock().unwrap();
    told.iter().copied().filter(|first| (0..ROWS).any(|i| !held.contains(&(first + i64::try_from(i).unwrap())))).collect()
}

/// Checks that every member of `group` runs again, takes a connection and
/// holds every transaction in `told`, once it has caught up with its
/// primary. A member whose process ended, as one that cannot open its
/// database ends, fails at once.
fn every_member_rejoins(group: &mut Group, told: &Told, start: &str) {
    for me in 1..=3 {
        let port = group.ports.sql[me - 1];
        let (mut ended, mut lacks) = (None, None);
        let child = &mut group.children[me - 1];
        let caught_up = eventually(|| {
            ended = child.try_wait().unwrap();
            if ended.is_some() {
                return true;
            }
            lacks = held_keys(port).map(|held| lacking(told, &held));
            lacks.as_ref().is_some_and(Vec::is_empty)
        });
        assert!(ended.is_none(), "member {me} ended after {start}, {ended:?}\n{}", group.told());
        assert!(caught_up, "member {me} after {start} lacks transactions told committed, the first {lacks:?}\n{}", group.told());
    }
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
    let lost = lacking(told, &held);
    assert!(
        lost.is_empty(),
        "{} of {} transactions told committed are lost, the first {:?}; the primary holds {} rows\n{}",
        lost.len(),
        told.lock().unwrap().len(),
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
    let mut group = Group::start(SMALL);
    let first = made_table(&group);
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

/// The sizes of the loads that found a member unable to start again, each
/// member's pool and memory budget larger.
const LARGER: Sizes = ("16777216", "268435456");

/// Verifies: [EXTENSION] RULES.md D57, D3803, D4040. A group of three
/// processes loaded by four clients is killed whole, every member outright
/// at once, while its clients commit. Started again from its files, every
/// member runs, rejoins and holds every transaction a client was told
/// committed, whatever its role when killed, not only a primary. Killed
/// whole again idle, and started again, every member does so again.
/// Regression test (R-TEST-7). The member that was primary when killed
/// could not open its database at either start, as a row's newest version
/// was of a transaction open on a following database.
#[test]
fn every_member_of_a_group_killed_whole_under_load_starts_again_and_rejoins() {
    let mut group = Group::start(LARGER);
    let first = made_table(&group);
    let told: Told = Arc::new(Mutex::new(Vec::new()));
    load_then_kill(&mut group, first, 1, &told);
    std::thread::sleep(Duration::from_secs(1));
    group.start_again();
    group.serving(-1).unwrap_or_else(|| panic!("a member serves after the kill\n{}", group.told()));
    every_member_rejoins(&mut group, &told, "the first start");
    group.kill();
    group.start_again();
    group.serving(-2).unwrap_or_else(|| panic!("a member serves after the idle kill\n{}", group.told()));
    every_member_rejoins(&mut group, &told, "the second start");
}
