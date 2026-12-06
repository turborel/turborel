//! A follower and a standby of range 1 started with the database's
//! settings beside the node's, as a replica backup is (RULES.md D3322,
//! D4070). Each starts, sets the node's at once, and leaves the
//! database's as the range's log holds them, the writer's committed
//! values. A reload of the follower's file leaves them too. Once the
//! writer is killed, the standby takes the range and logs the values it
//! was given, which the follower then replays.

use std::net::SocketAddr;

use turborel_client::connection::Trust;
use turborel_client::target::{Target, connect_to};
use turborel_test_support::client::rows;

use super::{Cluster, eventually, line, spawn};

/// What a node shows of the settings the test gives, the client CA's
/// value hidden from a user not its owner (RULES.md D3520).
const SHOWN: &str = "SELECT SETTING_NAME, COALESCE(TRIM(SETTING_VALUE), '?'), TRIM(VALUE_SOURCE) \
                     FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME IN \
                     ('SERVER.SHUTDOWN_TIMEOUT_MS', 'SERVER.TLS_CLIENT_CA', 'STORAGE.MAX_BYTES') ORDER BY SETTING_NAME";

/// The node's room each follower is given, a node's setting.
const ROOMY: &str = "1099511627776";

/// The rows of `SHOWN` with SERVER.SHUTDOWN_TIMEOUT_MS at `timeout` and
/// the client CA from `ca`, STORAGE.MAX_BYTES of the node.
fn shown(timeout: &str, ca: &str) -> Vec<String> {
    vec![
        format!("SERVER.SHUTDOWN_TIMEOUT_MS,{timeout},DATABASE"),
        format!("SERVER.TLS_CLIENT_CA,?,{ca}"),
        format!("STORAGE.MAX_BYTES,{ROOMY},NODE"),
    ]
}

/// The rows of `sql` at the node listening at `port`, none if it cannot
/// be asked.
fn rows_at(port: u16, sql: &str) -> Vec<String> {
    let at = Target::Tcp(SocketAddr::from(([127, 0, 0, 1], port)));
    let Ok(mut c) = connect_to(&at, "X", &mut Trust) else { return Vec::new() };
    let found = c.query(sql).map(|o| rows(&o)).unwrap_or_default();
    drop(c.terminate());
    found
}

/// Whether node `name` of `cluster` says it listens for clients.
fn listens(cluster: &Cluster, name: &str) -> bool {
    let told = std::fs::read_to_string(cluster.nodes.scratch.path(&format!("{name}.log.err"))).unwrap_or_default();
    told.contains("turboreld: listening at")
}

/// Starts follower `name` of range 1 at `port`, given the database's
/// SERVER.SHUTDOWN_TIMEOUT_MS and, by its file, SERVER.TLS_CLIENT_CA, and
/// the node's STORAGE.MAX_BYTES, with `more` settings. Gives its file and
/// its process's id.
fn follower(cluster: &mut Cluster, (name, port): (&str, u16), more: &[(&str, String)]) -> (std::path::PathBuf, u32) {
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
    let mut words = line(&nodes.scratch, &nodes.pki, (name, "FOLLOWER"), (&nodes.ports.logs, nodes.ports.pages), &settings);
    words.extend(["--config".to_owned(), file.display().to_string()]);
    turborel_test_support::ports::release(port);
    let child = spawn(&words);
    let id = child.id();
    cluster.compute.push(child);
    (file, id)
}

/// Verifies: [EXTENSION] RULES.md D3322, D3320, D3606, D3743, D4070.
/// Range 1's writer is started with SERVER.SHUTDOWN_TIMEOUT_MS 7000, which
/// it logs. A follower and a standby of the range are each started with
/// it at 5000, SERVER.TLS_CLIENT_CA from a file, and STORAGE.MAX_BYTES.
/// Both start and listen. Both show STORAGE.MAX_BYTES as the node's at
/// once, the timeout at the writer's 7000 as the database's, and the
/// client CA at its default, so neither set what it was given. On Unix a
/// SIGHUP of the follower, its file now holding its clients READ_ONLY,
/// takes the hold and leaves the client CA at its default, telling no
/// failure. The writer killed, the standby takes the range and logs what
/// it was given, so it shows the timeout at 5000 and the client CA as the
/// database's, and the follower replays both. Regression test (R-TEST-7).
/// A follower and a standby given a database's setting exited at start,
/// refused with SQLCODE -917.
#[test]
fn a_follower_and_a_standby_leave_the_databases_settings_to_the_log() {
    let mut cluster = Cluster::start();
    Cluster::kill(&mut cluster.compute[0]);
    let mut writer = cluster.nodes.compute_line(1, "compute1-given");
    writer.extend(["--set".to_owned(), "SERVER.SHUTDOWN_TIMEOUT_MS=7000".to_owned()]);
    cluster.compute[0] = spawn(&writer);
    cluster.serving[0] = "compute1-given".into();
    cluster.ready();
    let ports = turborel_test_support::ports::ports(2);
    let (plain, standby) = (ports[0], ports[1]);
    let (file, pid) = follower(&mut cluster, ("follower", plain), &[]);
    let taking = [("CLUSTER.STANDBY", "ON".to_owned()), ("CLUSTER.ADDRESS", format!("localhost:{standby}"))];
    follower(&mut cluster, ("standby", standby), &taking);
    assert!(eventually(|| listens(&cluster, "follower") && listens(&cluster, "standby")), "both start:\n{}", cluster.told());
    let committed = shown("7000", "DEFAULT");
    for port in [plain, standby] {
        let mut seen = Vec::new();
        let holds = eventually(|| {
            seen = rows_at(port, SHOWN);
            seen == committed
        });
        assert!(holds, "the writer's committed values and the node's own: {seen:?}\n{}", cluster.told());
    }
    #[cfg(unix)]
    {
        let held = format!("[SERVER]\nTLS_CLIENT_CA = '{}'\n[DATABASE]\nHOLD = 'READ_ONLY'\n", cluster.nodes.pki.authority.display());
        std::fs::write(&file, held).unwrap();
        assert!(std::process::Command::new("kill").args(["-HUP", &pid.to_string()]).status().unwrap().success());
        let asked = "SELECT TRIM(SETTING_VALUE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'DATABASE.HOLD'";
        assert!(eventually(|| rows_at(plain, asked) == ["READ_ONLY"]), "the reload takes the hold:\n{}", cluster.told());
        assert_eq!(rows_at(plain, SHOWN), committed, "the reload leaves the database's");
        let log = std::fs::read_to_string(cluster.nodes.scratch.path("follower.log")).unwrap_or_default();
        assert!(!log.contains("SIGHUP kept the setting"), "the reload refused nothing: {log}");
    }
    #[cfg(not(unix))]
    drop((file, pid));
    Cluster::kill(&mut cluster.compute[0]);
    let logged = shown("5000", "DATABASE");
    for port in [standby, plain] {
        let mut seen = Vec::new();
        let holds = eventually(|| {
            seen = rows_at(port, SHOWN);
            seen == logged
        });
        assert!(holds, "the standby logs what it was given: {seen:?}\n{}", cluster.told());
    }
}
