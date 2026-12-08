//! A writer, a follower and a standby of range 1 started with database
//! settings beside the node's (RULES.md D3322, D4070, D4125, D4262). Range
//! 1 is each node's default, so a client naming nothing is served by it
//! (D4260), and the database settings given at start reach it as they
//! reach the node's own database, logged once the node writes the range.
//! The node's own settings, the client CA among them (D4103), are given
//! to the range's database too, and never logged there. A reload of the
//! follower's file changes its own database alone. Once the writer is
//! killed, the standby takes the range, logs the settings it was given
//! and makes its owner, who sets the range's settings in SQL, which the
//! follower replays.

use std::net::SocketAddr;

use turborel_client::connection::Trust;
use turborel_client::target::{Target, connect_offering};
use turborel_client::timeouts::Timeouts;
use turborel_client::told::Offer;
use turborel_test_support::client::rows;

use super::{Cluster, eventually, line, spawn};

/// What a node shows of the settings the test gives, the client CA's
/// value left out, as it is hidden from a user not the owner (RULES.md
/// D3520).
const SHOWN: &str = "SELECT SETTING_NAME, CASE WHEN SETTING_NAME = 'SERVER.TLS_CLIENT_CA' THEN '?' \
                     ELSE TRIM(SETTING_VALUE) END, TRIM(VALUE_SOURCE) \
                     FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME IN \
                     ('SERVER.SHUTDOWN_TIMEOUT_MS', 'SERVER.TLS_CLIENT_CA', 'STORAGE.MAX_BYTES') ORDER BY SETTING_NAME";

/// The node's room each follower is given, a node's setting.
const ROOMY: &str = "1099511627776";

/// The rows of `SHOWN` with SERVER.SHUTDOWN_TIMEOUT_MS at `timeout` of
/// the source `source` and the client CA of `ca`, STORAGE.MAX_BYTES of
/// the node.
fn shown((timeout, source): (&str, &str), ca: &str) -> Vec<String> {
    vec![
        format!("SERVER.SHUTDOWN_TIMEOUT_MS,{timeout},{source}"),
        format!("SERVER.TLS_CLIENT_CA,?,{ca}"),
        format!("STORAGE.MAX_BYTES,{ROOMY},NODE"),
    ]
}

/// The rows of `sql` at the node listening at `port`, in the database
/// `offer` enters, none if it cannot be asked.
fn rows_at(port: u16, offer: Offer, sql: &str) -> Vec<String> {
    let at = Target::Tcp(SocketAddr::from(([127, 0, 0, 1], port)));
    let Ok(mut c) = connect_offering(&at, ("X", &mut Trust), (Timeouts::default(), offer)) else { return Vec::new() };
    let found = c.query(sql).map(|o| rows(&o)).unwrap_or_default();
    drop(c.terminate());
    found
}

/// Runs `sql` as X and commits in a session naming range 1 at the node
/// listening at `port`, if it can be asked.
fn set_at(port: u16, sql: &str) {
    let at = Target::Tcp(SocketAddr::from(([127, 0, 0, 1], port)));
    let Ok(mut c) = connect_offering(&at, ("X", &mut Trust), (Timeouts::default(), Offer::default().range(1))) else { return };
    // A refusal is seen in what the range then shows, asked again.
    drop(c.query(sql).and_then(|_| c.query("COMMIT")));
    drop(c.terminate());
}

/// The database of range 1 at a follower, or at the node writing it.
fn range_one() -> Offer {
    Offer::default().database("RANGE_1")
}

/// The node's own database, which a client names NODE on a node of
/// ranges (RULES.md D4261).
fn own_one() -> Offer {
    Offer::default().database("NODE")
}

/// Whether node `name` of `cluster` says it listens for clients.
fn listens(cluster: &Cluster, name: &str) -> bool {
    let told = std::fs::read_to_string(cluster.nodes.scratch.path(&format!("{name}.log.err"))).unwrap_or_default();
    told.contains("turboreld: listening at")
}

/// Starts follower `name` of range 1 at `port`, given the database's
/// SERVER.SHUTDOWN_TIMEOUT_MS and, by its file, SERVER.TLS_CLIENT_CA, and
/// the node's STORAGE.MAX_BYTES, with `more` settings and `words` on its
/// command line. Gives its file and its process's id.
fn follower(cluster: &mut Cluster, (name, port): (&str, u16), (more, words): (&[(&str, String)], &[String])) -> (std::path::PathBuf, u32) {
    let nodes = &cluster.nodes;
    let file = nodes.scratch.path(&format!("{name}.toml"));
    std::fs::write(&file, format!("[SERVER]\nTLS_CLIENT_CA = '{}'\n", nodes.pki.authority.display())).unwrap();
    let mut settings = vec![
        ("CLUSTER.RANGES", "1".to_owned()),
        ("SERVER.PORT", port.to_string()),
        ("SERVER.SHUTDOWN_TIMEOUT_MS", "5000".to_owned()),
        ("STORAGE.MAX_BYTES", ROOMY.to_owned()),
    ];
    settings.extend(more.iter().cloned());
    let mut command = line(&nodes.scratch, &nodes.pki, (name, "FOLLOWER"), (&nodes.ports.logs, nodes.ports.pages), &settings);
    command.extend(["--config".to_owned(), file.display().to_string()]);
    command.extend(words.iter().cloned());
    turborel_test_support::ports::release(port);
    let child = spawn(&command);
    let id = child.id();
    cluster.compute.push(child);
    (file, id)
}

/// Verifies: [EXTENSION] RULES.md D3322, D3320, D3606, D3743, D4070,
/// D4125, D4103, D4260, D4262. Range 1's writer is started with
/// SERVER.SHUTDOWN_TIMEOUT_MS 3000, a database's setting, and its one range
/// is its default. A client naming nothing is served by range 1, which
/// shows 3000 as the database's, logged once the writer writes, as a
/// client naming the range sees, and the node's own database, named NODE,
/// shows it too. Range 1 holds SERVER.TRUST_LOCAL ON, given at start and
/// read as it opens. A follower and a standby of the range are each started
/// with it at 5000, SERVER.TLS_CLIENT_CA from a file, and
/// STORAGE.MAX_BYTES, the standby with the owner X. Both start and listen.
/// Each node's own database shows the timeout at 5000 as the database's,
/// and the client CA and STORAGE.MAX_BYTES as the node's. Each node's
/// database of range 1, which writes nothing yet, shows the writer's 3000
/// replayed, and the client CA and STORAGE.MAX_BYTES as the node's, given
/// them too. The follower's are asked before the standby starts, and on
/// Unix a SIGHUP of the follower, its file now holding its clients
/// READ_ONLY, takes the hold on its own database and leaves range 1's
/// settings, telling no failure. A standby on a machine slow enough to
/// miss the writer for two view timeouts takes the range at once, so its
/// range shows the writer's 3000 or its own 5000. The writer killed, the
/// standby takes the range, logs its 5000 and makes X its owner, so the
/// follower holds both. X sets the range's timeout to 7000 at the standby, in a session
/// naming the range, and the follower replays it. A client naming nothing
/// at the standby is served by range 1, seeing the 7000, while the
/// standby's own database keeps its 5000. Regression test (R-TEST-7). A
/// client naming nothing entered the node's own database, kept in memory,
/// and the settings given at start never reached the range.
#[test]
fn a_follower_and_a_standby_give_their_default_range_the_settings_given_at_start() {
    let mut cluster = Cluster::start();
    Cluster::kill(&mut cluster.compute[0]);
    let mut writer = cluster.nodes.compute_line(1, "compute1-given");
    writer.extend(["--set", "SERVER.SHUTDOWN_TIMEOUT_MS=3000"].map(str::to_owned));
    cluster.compute[0] = spawn(&writer);
    cluster.serving[0] = "compute1-given".into();
    cluster.ready();
    let written = cluster.nodes.ports.compute[0];
    let given = shown(("3000", "DATABASE"), "DEFAULT");
    // The writer is given no STORAGE.MAX_BYTES, so its last row is left out.
    let at_writer = |offer: Offer| rows_at(written, offer, SHOWN).get(..2) == given.get(..2);
    assert!(eventually(|| at_writer(Offer::default())), "a client naming nothing, in range 1:\n{}", cluster.told());
    assert!(at_writer(Offer::default().range(1)), "a client naming range 1");
    // Read as the range opens, so set before it opens, and never logged.
    let trusted = "SELECT TRIM(SETTING_VALUE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'SERVER.TRUST_LOCAL'";
    assert_eq!(rows_at(written, Offer::default(), trusted), ["ON"], "range 1 takes SERVER.TRUST_LOCAL as it opens");
    assert_eq!(rows_at(written, own_one(), SHOWN)[0], "SERVER.SHUTDOWN_TIMEOUT_MS,3000,DATABASE", "the writer's own database");
    let password = cluster.nodes.scratch.path("x.password");
    std::fs::write(&password, "x's\n").unwrap();
    // A password file others may read is refused.
    #[cfg(unix)]
    std::fs::set_permissions(&password, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    let ports = turborel_test_support::ports::ports(2);
    let (plain, standby) = (ports[0], ports[1]);
    let (file, pid) = follower(&mut cluster, ("follower", plain), (&[], &[]));
    assert!(eventually(|| listens(&cluster, "follower")), "the follower starts:\n{}", cluster.told());
    let own = shown(("5000", "DATABASE"), "NODE");
    let range = shown(("3000", "DATABASE"), "NODE");
    let taken = shown(("5000", "DATABASE"), "NODE");
    // Asked before the standby starts, as a standby on a machine slow
    // enough to miss the writer for two view timeouts takes the range at
    // once and logs its own 5000 there.
    let mut seen = (Vec::new(), Vec::new());
    let holds = eventually(|| {
        seen = (rows_at(plain, own_one(), SHOWN), rows_at(plain, range_one(), SHOWN));
        seen == (own.clone(), range.clone())
    });
    assert!(holds, "the follower's own settings, and the range's: {seen:?}\n{}", cluster.told());
    #[cfg(unix)]
    reloaded(&cluster, (plain, &file, pid), &range);
    #[cfg(not(unix))]
    drop((file, pid));
    let taking = [("CLUSTER.STANDBY", "ON".to_owned()), ("CLUSTER.ADDRESS", format!("localhost:{standby}"))];
    let owning = ["--owner".to_owned(), "X".to_owned(), "--password-file".to_owned(), password.display().to_string()];
    follower(&mut cluster, ("standby", standby), (&taking, &owning));
    assert!(eventually(|| listens(&cluster, "standby")), "the standby starts:\n{}", cluster.told());
    let holds = eventually(|| {
        seen = (rows_at(standby, own_one(), SHOWN), rows_at(standby, range_one(), SHOWN));
        seen.0 == own && (seen.1 == range || seen.1 == taken)
    });
    assert!(holds, "the standby's own settings, and the range's: {seen:?}\n{}", cluster.told());
    Cluster::kill(&mut cluster.compute[0]);
    let owner = "SELECT IS_OWNER FROM INFORMATION_SCHEMA.USERS WHERE USER_NAME = 'X'";
    assert!(eventually(|| rows_at(plain, range_one(), owner) == ["YES"]), "the standby makes X the range's owner:\n{}", cluster.told());
    assert!(eventually(|| rows_at(plain, range_one(), SHOWN) == taken), "the standby logs its 5000:\n{}", cluster.told());
    let logged = shown(("7000", "DATABASE"), "NODE");
    let set = || {
        set_at(standby, "SET DATABASE SERVER.SHUTDOWN_TIMEOUT_MS = 7000");
        rows_at(plain, range_one(), SHOWN) == logged
    };
    assert!(eventually(set), "X sets the range's timeout, replayed:\n{}", cluster.told());
    assert_eq!(rows_at(standby, Offer::default(), SHOWN), logged, "a client naming nothing at the standby, in range 1");
    assert_eq!(rows_at(standby, own_one(), SHOWN), own, "the standby's own database keeps its own");
}

/// Reloads the follower listening at `plain`, of process `pid`, its file
/// `file` now holding its clients READ_ONLY, and finds the hold taken on
/// its own database and its range 1 still showing `range`, no failure
/// told.
#[cfg(unix)]
fn reloaded(cluster: &Cluster, (plain, file, pid): (u16, &std::path::Path, u32), range: &[String]) {
    let held = format!("[SERVER]\nTLS_CLIENT_CA = '{}'\n[DATABASE]\nHOLD = 'READ_ONLY'\n", cluster.nodes.pki.authority.display());
    std::fs::write(file, held).unwrap();
    assert!(std::process::Command::new("kill").args(["-HUP", &pid.to_string()]).status().unwrap().success());
    let asked = "SELECT TRIM(SETTING_VALUE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'DATABASE.HOLD'";
    assert!(eventually(|| rows_at(plain, own_one(), asked) == ["READ_ONLY"]), "the reload takes the hold:\n{}", cluster.told());
    assert_eq!(rows_at(plain, range_one(), SHOWN), range, "the reload leaves the range's");
    let log = std::fs::read_to_string(cluster.nodes.scratch.path("follower.log")).unwrap_or_default();
    assert!(!log.contains("SIGHUP kept the setting"), "the reload refused nothing: {log}");
}
