//! `turboreld` in a control group of version 2 whose memory limit changes
//! while it runs (RULES.md D2960 to D2964, D3700, D3701), and one under a
//! fixed limit that more clients log in to than its memory holds (D3910).
//! The program is started in a scope of its own that systemd makes,
//! `systemd-run --scope -p
//! MemoryMax=`, and the limit is moved with `systemctl set-property`, as an
//! operator or a container's manager does. That needs root through sudo
//! with no password and systemd, as a hosted runner has, and the test asks
//! for it by TURBOREL_CGROUP_TEST=1. Elsewhere it says why it is passed by
//! and passes, and the unit and integration tests follow a limit a test
//! gives instead.

use std::net::{SocketAddr, TcpListener};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use turborel_client::connection::{self, Connection, Trust};
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};

/// What asks for the test, where a control group may be made.
const ASKED: &str = "TURBOREL_CGROUP_TEST";
/// The root of the control groups of version 2.
const CGROUPS: &str = "/sys/fs/cgroup";
/// The longest a change of the limit may take to be followed. The job
/// reads it each second; the bound only turns a hang into a failure.
const PATIENCE: Duration = Duration::from_secs(30);
const MIB: u64 = 1 << 20;

/// Why the test cannot run here, if it cannot.
fn passed_by() -> Option<String> {
    if std::env::var(ASKED).as_deref() != Ok("1") {
        return Some(format!("{ASKED}=1 is not set"));
    }
    if !std::path::Path::new(CGROUPS).join("cgroup.controllers").exists() {
        return Some(format!("{CGROUPS} holds no control groups of version 2"));
    }
    let sudo = Command::new("sudo").args(["-n", "systemd-run", "--version"]).output();
    if !sudo.is_ok_and(|o| o.status.success()) {
        return Some("sudo with no password, or systemd-run, is not here".to_owned());
    }
    None
}

/// A port no one listens on now.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Runs `systemctl` as root with `args`, which must succeed.
fn systemctl(args: &[&str]) {
    let status = Command::new("sudo").arg("-n").arg("systemctl").args(args).status().unwrap();
    assert!(status.success(), "systemctl {args:?}");
}

/// `turboreld` started as this user in the scope `unit` of `limit` bytes,
/// serving a database kept in `scratch` on `port`, made with the owner
/// OWNER, who sees SERVER, its events in `scratch`'s `log` and what it
/// says on standard error in its `said`, with the settings `set` too. Its
/// soft limit of open files is raised to the hard one first, so many
/// connections are bounded by memory, not by descriptors.
fn started(unit: &str, limit: u64, port: u16, scratch: &Scratch, set: &[&str]) -> Child {
    let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
    let password = scratch.path("password");
    std::fs::write(&password, "secret\n").unwrap();
    std::fs::set_permissions(&password, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let said = std::fs::File::create(scratch.path("said")).unwrap();
    let (dir, log, program) = (scratch.path("db"), scratch.path("log"), env!("CARGO_BIN_EXE_turboreld"));
    Command::new("sudo")
        .args(["-n", "systemd-run", "--scope", "--quiet", &format!("--unit={unit}"), &format!("--uid={}", uid.trim())])
        .arg(format!("--property=MemoryMax={limit}"))
        .args(["/bin/sh", "-c", "ulimit -n \"$(ulimit -Hn)\" 2>/dev/null; exec \"$0\" \"$@\""])
        .arg(program)
        .args(["--dir", &dir.display().to_string(), "--log", &log.display().to_string()])
        .args(["--owner", "OWNER", "--password-file", &password.display().to_string()])
        .args(["--set", &format!("SERVER.PORT={port}"), "--set", "SERVER.TRUST_LOCAL=ON"])
        .args(set.iter().flat_map(|setting| ["--set", setting]))
        .stdout(Stdio::null())
        .stderr(said)
        .spawn()
        .unwrap()
}

/// A connection to the server on `port` as OWNER, once it listens. What it
/// said, `said`, is shown if it never does.
fn connected(port: u16, said: &std::path::Path) -> Connection<std::net::TcpStream> {
    let at: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let began = Instant::now();
    loop {
        match connection::connect(at, "OWNER", &mut Trust) {
            Ok(c) => return c,
            Err(e) => assert!(began.elapsed() < PATIENCE, "the server never listened: {e}; {:?}", std::fs::read_to_string(said)),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The limit, its source, the budget and the pool SERVER shows, by commas.
fn shown(c: &mut Connection<std::net::TcpStream>) -> String {
    rows(&c.query("SELECT MEMORY_LIMIT, MEMORY_LIMIT_SOURCE, MEMORY_BUDGET, POOL_BYTES FROM INFORMATION_SCHEMA.SERVER").unwrap()).concat()
}

/// What SERVER shows of a container's limit of `limit` bytes.
fn of(limit: u64) -> String {
    let budget = (limit >> 2_u32) * 3;
    format!("{limit},CONTAINER,{budget},{}", budget.checked_div(3).unwrap())
}

/// Waits until SERVER shows `want`, and says whether it did in time.
fn becomes(c: &mut Connection<std::net::TcpStream>, want: &str) -> bool {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if shown(c) == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The bytes the scope `unit` holds now, as its group counts them.
fn current(unit: &str) -> u64 {
    let show = Command::new("systemctl").args(["show", "--property=ControlGroup", "--value", &format!("{unit}.scope")]).output().unwrap();
    let group = String::from_utf8(show.stdout).unwrap();
    let text = std::fs::read_to_string(format!("{CGROUPS}{}/memory.current", group.trim())).unwrap();
    text.trim().parse().unwrap()
}

/// Verifies: [DESIGN] RULES.md D2960, D2961, D2962, D2963, D2964. In a
/// scope of 512 MiB, SERVER shows the container's limit, its source, and
/// the budget and pool sized of it. The limit raised to 1 GiB is followed
/// within seconds, the pool grown. Lowered to 256 MiB while rows are
/// written, it is followed too, and every statement succeeds, and the
/// memory the scope holds is under its limit after. Where no group can be
/// made the test says why and passes.
#[test]
fn a_container_limit_is_followed_as_it_moves() {
    if let Some(why) = passed_by() {
        eprintln!("contained: passed by, as {why}");
        return;
    }
    let (unit, port) = (format!("turborel-contained-{}", std::process::id()), free_port());
    let scratch = Scratch::new("turboreld-contained");
    let mut child = started(&unit, 512 * MIB, port, &scratch, &[]);
    let mut c = connected(port, &scratch.path("said"));
    c.set_autocommit(true);
    assert_eq!(shown(&mut c), of(512 * MIB), "the limit of its scope");
    assert_eq!(done(&c.query("CREATE SCHEMA AUTHORIZATION OWNER CREATE TABLE T (K INTEGER, F CHAR(200))").unwrap()), 0);
    systemctl(&["set-property", "--runtime", &format!("{unit}.scope"), &format!("MemoryMax={}", 1024 * MIB)]);
    assert!(becomes(&mut c, &of(1024 * MIB)), "raised: {}", shown(&mut c));
    for k in 0..200 {
        assert_eq!(done(&c.query(&format!("INSERT INTO T VALUES ({k}, 'row')")).unwrap()), 0);
    }
    systemctl(&["set-property", "--runtime", &format!("{unit}.scope"), &format!("MemoryMax={}", 256 * MIB)]);
    for k in 200..400 {
        assert_eq!(done(&c.query(&format!("INSERT INTO T VALUES ({k}, 'row')")).unwrap()), 0, "a statement as the limit falls");
    }
    assert!(becomes(&mut c, &of(256 * MIB)), "lowered: {}", shown(&mut c));
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["400"]);
    assert!(current(&unit) < 256 * MIB, "the scope holds {} bytes", current(&unit));
    drop(c);
    systemctl(&["stop", &format!("{unit}.scope")]);
    drop(child.wait());
}

/// The kills of the scope `unit` its group counted when its memory ran
/// out, `oom_kill` of its `memory.events`.
fn killed(unit: &str) -> u64 {
    let show = Command::new("systemctl").args(["show", "--property=ControlGroup", "--value", &format!("{unit}.scope")]).output().unwrap();
    let group = String::from_utf8(show.stdout).unwrap();
    let text = std::fs::read_to_string(format!("{CGROUPS}{}/memory.events", group.trim())).unwrap();
    text.lines().find_map(|l| l.strip_prefix("oom_kill ")).map_or(0, |n| n.trim().parse().unwrap())
}

/// The clients that log in and work at once.
const CLIENTS: usize = 256;
/// The most logins tried past those before one is refused.
const MOST_LOGINS: usize = 1500;
/// The rows of the table the clients read.
const ROWS: usize = 20_000;

/// Verifies: [DESIGN] RULES.md D3700, D3701, D3910. In a scope of 512 MiB
/// with SERVER.MAX_CONNECTIONS set past what its memory holds, 256
/// clients log in and each runs keyed reads and a count at once, every
/// statement succeeding. Logins past them are taken until the budget
/// cannot hold another connection's floor, and that one is refused with
/// SQLSTATE 08004, its message naming the memory, and counted in SERVER.
/// The server is never killed for memory, and its scope's group counts no
/// kill. Where no group can be made the test says why and passes.
#[test]
fn more_clients_than_the_memory_holds_are_refused_not_killed() {
    if let Some(why) = passed_by() {
        eprintln!("contained: passed by, as {why}");
        return;
    }
    let (unit, port) = (format!("turborel-admitted-{}", std::process::id()), free_port());
    let scratch = Scratch::new("turboreld-admitted");
    let mut child = started(&unit, 512 * MIB, port, &scratch, &["SERVER.MAX_CONNECTIONS=5000"]);
    let mut c = connected(port, &scratch.path("said"));
    c.set_autocommit(true);
    let made = "CREATE SCHEMA AUTHORIZATION OWNER CREATE TABLE T (K INTEGER PRIMARY KEY, F CHAR(200))";
    assert_eq!(done(&c.query(made).unwrap()), 0);
    for first in (0..ROWS).step_by(500) {
        let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, 'row {k}')")).collect();
        assert_eq!(done(&c.query(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap()), 0);
    }
    let said = scratch.path("said");
    let clients: Vec<_> = (0..CLIENTS).map(|_| connected(port, &said)).collect();
    let working = std::thread::scope(|threads| {
        let ran: Vec<_> = clients
            .into_iter()
            .enumerate()
            .map(|(n, mut client)| {
                threads.spawn(move || {
                    client.set_autocommit(true);
                    for k in (n..ROWS).step_by(CLIENTS * 4).take(20) {
                        assert_eq!(rows(&client.query(&format!("SELECT K FROM T WHERE K = {k}")).unwrap()), [k.to_string()]);
                    }
                    assert_eq!(rows(&client.query("SELECT COUNT(*) FROM T WHERE F <> 'none'").unwrap()), [ROWS.to_string()]);
                    client
                })
            })
            .collect();
        ran.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()
    });
    let at: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let mut more = Vec::new();
    let refusal = loop {
        match connection::connect(at, "OWNER", &mut Trust) {
            Ok(held) => more.push(held),
            Err(e) => break e,
        }
        assert!(more.len() < MOST_LOGINS, "no login refused past {MOST_LOGINS}");
    };
    assert_eq!(refusal.sqlstate, "08004", "{refusal:?}");
    assert!(refusal.message.contains("as many connections as its memory holds"), "{}", refusal.message);
    let counted = rows(&c.query("SELECT REFUSED_OVER_MEMORY FROM INFORMATION_SCHEMA.SERVER").unwrap());
    assert_eq!(counted, ["1"], "counted");
    assert_eq!(child.try_wait().unwrap(), None, "the server runs; it said {:?}", std::fs::read_to_string(&said));
    assert_eq!(killed(&unit), 0, "no kill for memory");
    assert!(current(&unit) < 512 * MIB, "the scope holds {} bytes", current(&unit));
    eprintln!("contained: {CLIENTS} clients and {} more admitted, the scope holding {} bytes", more.len(), current(&unit));
    drop((more, working, c));
    systemctl(&["stop", &format!("{unit}.scope")]);
    drop(child.wait());
}
