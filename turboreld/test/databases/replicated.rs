//! A database served beside the default as a member of a replica group of
//! its own (RULES.md D1551, D57). Its node's settings are in the
//! configuration file `turboreld.toml` of its directory, so three programs,
//! each serving an unreplicated default, replicate SALES among them.

use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use turborel_client::connection::{self, Connection, Trust};
use turborel_client::told::Offer;
use turborel_test_support::Scratch;
use turborel_test_support::client::{done, rows};
use turborel_test_support::tls::{Pki, pki};
use turboreld::Owner;

use crate::program::{Running, config, running};
use crate::replication::past_reopen;

/// How long a node is given to serve, or a backup to hold what the primary
/// does, as in `replication.rs`.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long to wait between looks.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// Whether `done` comes true within `PATIENCE`.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if done() {
            return true;
        }
        std::thread::sleep(LOOK_AGAIN);
    }
    done()
}

/// The storage limit each member's file gives, which no test fills.
const CAP: u64 = 1_099_511_627_776;

/// What a member shows of its storage limit, as its own node's.
const LIMIT: &str =
    "SELECT TRIM(SETTING_VALUE), TRIM(VALUE_SOURCE) FROM INFORMATION_SCHEMA.SETTINGS WHERE SETTING_NAME = 'STORAGE.MAX_BYTES'";

/// Writes the configuration file of `dir`, making its database member `me`
/// of the group at `ports`, its links secured by `pki`, its clients of
/// this machine trusted, its storage limit `CAP`.
fn own_file(dir: &Path, (me, ports): (usize, &[u16]), pki: &Pki) {
    std::fs::create_dir_all(dir).unwrap();
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    // Its port is let go as its node is about to listen there (RULES.md D3230).
    turborel_test_support::ports::release(ports[me - 1]);
    let text = format!(
        "[SERVER]\nTRUST_LOCAL = 'ON'\nTLS_CERTIFICATE = '{}'\nTLS_KEY = '{}'\n\n[REPLICATION]\nREPLICA = {me}\nMEMBERS = '{}'\nCA = '{}'\nTICK_MS = 50\n\n[STORAGE]\nMAX_BYTES = {CAP}\n",
        pki.chain.display(),
        pki.key.display(),
        members.join(","),
        pki.authority.display()
    );
    std::fs::write(dir.join("turboreld.toml"), text).unwrap();
}

/// A connection to `running` as `user`, trusted, of `database` or of the
/// default for none, committing each statement.
fn to(running: &Running, user: &str, database: Option<&str>) -> connection::Result<Connection<TcpStream>> {
    let at: SocketAddr = running.0[0].parse().unwrap();
    let offer = database.map_or_else(Offer::default, |d| Offer::default().database(d));
    let mut c = past_reopen(|| Connection::open_offering(TcpStream::connect(at).unwrap(), (user, &mut Trust), offer.clone()))?;
    c.set_autocommit(true);
    Ok(c)
}

/// The rows of `sql` in SALES at `running`, as `user`, none if it fails.
fn sales_rows(running: &Running, user: &str, sql: &str) -> Vec<String> {
    to(running, user, Some("SALES")).and_then(|mut c| c.query(sql)).map(|o| rows(&o)).unwrap_or_default()
}

/// Whether `sql` is done in SALES at `running` as X within `PATIENCE`.
fn done_in_sales(running: &Running, sql: &str) -> bool {
    eventually(|| to(running, "X", Some("SALES")).and_then(|mut c| c.query(sql)).is_ok_and(|o| done(&o) == 0))
}

/// Verifies: [EXTENSION] RULES.md D1551, D57. Three programs each serve
/// a default of their own and SALES, a member of one group by the file of
/// its directory, given `--owner` as the group is new. The first's SALES
/// serves, makes the owner, and its rows are read at the backups, which
/// refuse writes. No default holds them. Each member's SALES, the
/// backups' too, shows the storage limit its file gives as NODE (RULES.md
/// D3320). One backup's SALES closed and opened again follows the group,
/// holds what was committed meanwhile, and shows its limit still. Each
/// member's directory, made as its program first opened it, records a
/// member in its member file (RULES.md D3670).
#[test]
fn a_served_database_replicates_on_its_own() {
    let scratch = Scratch::new("turboreld-databases-replicated");
    let pki = pki("turboreld-databases-replicated-pki");
    let ports = turborel_test_support::ports::ports(3);
    let nodes: Vec<Running> = (1..=3)
        .map(|me| {
            let dir = scratch.path(&format!("sales{me}"));
            own_file(&dir, (me, &ports), &pki);
            let log = scratch.path(&format!("node{me}.log"));
            let line = format!(
                "--memory --set SERVER.PORT=0 --set SERVER.TRUST_LOCAL=ON --set SERVER.DATABASES=SALES={} --log {}",
                dir.display(),
                log.display()
            );
            let mut node = config(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
            node.owner = Some(Owner { name: "OWNER".into(), password: Some("secret".into()) });
            running(node)
        })
        .collect();
    assert!(done_in_sales(&nodes[0], "CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"), "the first serves");
    assert!(done_in_sales(&nodes[0], "INSERT INTO T VALUES (1), (2)"));
    for backup in &nodes[1..] {
        assert!(eventually(|| sales_rows(backup, "X", "SELECT K FROM T ORDER BY K") == ["1", "2"]), "a backup holds the rows");
        let refused = to(backup, "X", Some("SALES")).unwrap().query("INSERT INTO T VALUES (9)").err().map(|e| e.sqlcode);
        assert_eq!(refused, Some(-917), "a backup refuses a write");
        assert!(to(backup, "X", None).unwrap().query("SELECT K FROM X.T").is_err(), "not in the default");
    }
    let limited = format!("{CAP},NODE");
    for node in &nodes {
        assert_eq!(sales_rows(node, "X", LIMIT), std::slice::from_ref(&limited), "each member's own limit");
    }
    let shown = "SELECT MEMBER, IS_SELF, ROLE FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    assert!(eventually(|| sales_rows(&nodes[0], "OWNER", shown) == ["1,YES,PRIMARY", "2,NO,BACKUP", "3,NO,BACKUP"]), "the owner made");
    let mut operator = to(&nodes[1], "OWNER", None).unwrap();
    assert_eq!(done(&operator.query("CLOSE DATABASE SALES").unwrap()), 0);
    assert!(done_in_sales(&nodes[0], "INSERT INTO T VALUES (3)"));
    assert_eq!(done(&operator.query("OPEN DATABASE SALES").unwrap()), 0);
    assert!(eventually(|| sales_rows(&nodes[1], "X", "SELECT K FROM T ORDER BY K") == ["1", "2", "3"]), "it follows again");
    assert_eq!(sales_rows(&nodes[1], "X", LIMIT), [limited], "opened again");
    for me in 1..=3 {
        let file = scratch.path(&format!("sales{me}")).join(turborel::db::MEMBER_FILE);
        assert_eq!(std::fs::read_to_string(file).unwrap(), "member\n", "member {me}");
    }
    for (_, stop, thread) in nodes {
        stop.send(()).unwrap();
        thread.join().unwrap().unwrap();
    }
}
