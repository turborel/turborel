//! A replica group of nodes in one process (RULES.md D57). Each is a
//! database kept in files, prepared as its settings say, opened to follow
//! and started on the server's runtime, linked to the others over TCP
//! with mutual TLS. The first member serves view 0, and the backups hold
//! what it commits. INFORMATION_SCHEMA.REPLICAS shows the group. Its node
//! stopped, another serves. Opened again from its files, it rejoins.

use std::sync::Arc;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions, Session};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::Code;
use turborel::value::{Decimal, Value};
use turborel_replication::{ReplicaId, Transport};
use turborel_server::replication::{self, Replication};
use turborel_server::settings::{self, MEMBERS, REPLICA, REPLICATION_CA, REPLICATION_TLS, TICK_MS};
use turborel_test_support::database::rows;
// Each member's port comes from below the system's own range, held until
// its node starts (RULES.md D3230).
pub(crate) use turborel_test_support::ports::{ports, release};
use turborel_test_support::replication::contract::check_transport;

use crate::common::{Kept, Pki, Scratch, pki, secured};

/// How long a node is given to serve, or a backup to hold what the primary
/// does.
const PATIENCE: Duration = Duration::from_secs(30);

/// Whether `done` comes true within `PATIENCE`.
pub(crate) fn eventually(done: impl FnMut() -> bool) -> bool {
    within(PATIENCE, done)
}

/// The most times its bound a wait on progress lasts in all, however long
/// what it watches keeps moving (`moving`, RULES.md D4286).
const MOVING_BOUNDS: u32 = 4;

/// Whether `done` comes true before `PATIENCE` and `more` past it pass
/// with `progress` unchanged, the wait begun again each time it changes,
/// up to `MOVING_BOUNDS` times that bound in all (RULES.md D4286).
pub(crate) fn moving<P: PartialEq>(more: Duration, progress: impl FnMut() -> P, done: impl FnMut() -> bool) -> bool {
    moving_within(PATIENCE.saturating_add(more), progress, done)
}

/// Whether `done` comes true before `bound` passes with `progress`
/// unchanged, as `moving` waits.
fn moving_within<P: PartialEq>(bound: Duration, mut progress: impl FnMut() -> P, mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    let (mut seen, mut moved) = (progress(), began);
    while moved.elapsed() < bound && began.elapsed() < bound.saturating_mul(MOVING_BOUNDS) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
        let now = progress();
        if now != seen {
            (seen, moved) = (now, Instant::now());
        }
    }
    done()
}

/// Whether `done` comes true within `PATIENCE` and `more` past it.
pub(crate) fn within(more: Duration, mut done: impl FnMut() -> bool) -> bool {
    let (began, patience) = (Instant::now(), PATIENCE.saturating_add(more));
    while began.elapsed() < patience {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

/// A node of a group, started.
pub(crate) struct Node {
    pub(crate) db: Database,
    pub(crate) replica: Replication,
    pub(crate) kept: Kept,
}

/// Member `me` of the group whose members are at `ports`, its database in
/// `scratch` under its own name, secured by `pki` (or in the clear if
/// none), started on `runtime`; told the group is new, as `--owner`
/// tells a node, if `new_group`.
pub(crate) fn start(
    scratch: &Scratch,
    (me, ports): (u32, &[u16]),
    pki: Option<&Pki>,
    runtime: &tokio::runtime::Runtime,
    new_group: bool,
) -> Node {
    start_with(scratch, (me, ports), (pki, runtime), (new_group, &[]))
}

/// A node as `start` starts one, its text node settings `set` set
/// besides.
pub(crate) fn start_with(
    scratch: &Scratch,
    (me, ports): (u32, &[u16]),
    (pki, runtime): (Option<&Pki>, &tokio::runtime::Runtime),
    (new_group, set): (bool, &[(&str, &str)]),
) -> Node {
    let set: Vec<(&str, Value)> = set.iter().map(|&(name, value)| (name, Value::Char(value.into()))).collect();
    start_with_values(scratch, (me, ports), (pki, runtime), (new_group, &set))
}

/// A node as `start` starts one, its node settings `set` set besides,
/// after its own, so one of them may be set again.
pub(crate) fn start_with_values(
    scratch: &Scratch,
    (me, ports): (u32, &[u16]),
    (pki, runtime): (Option<&Pki>, &tokio::runtime::Runtime),
    (new_group, set): (bool, &[(&str, Value)]),
) -> Node {
    let db = Database::new();
    let kept = Kept::default();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    settings::declare_replication(&db).unwrap();
    let text = |s: &str| Value::Char(s.into());
    let number = |n: u32| Value::Exact(Decimal::new(i128::from(n), 0));
    match pki {
        Some(pki) => {
            secured(&db, pki, "OFF");
            db.set_setting(REPLICATION_CA, &text(&pki.authority.display().to_string())).unwrap();
        }
        None => db.set_setting(REPLICATION_TLS, &text("OFF")).unwrap(),
    }
    let members: Vec<String> = ports.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    db.set_setting(REPLICA, &number(me)).unwrap();
    db.set_setting(MEMBERS, &text(&members.join(","))).unwrap();
    // Ticks slow enough that a backup under the test suite's load does not
    // give its primary up for want of a heartbeat.
    db.set_setting(TICK_MS, &number(50)).unwrap();
    for (name, value) in set {
        db.set_setting(name, value).unwrap();
    }
    let dir = scratch.path(&format!("node{me}"));
    let prepared = replication::prepare(&db, &dir, new_group).unwrap().unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    let holds = db.open_following(&fs, &dir, &OpenOptions::default()).unwrap();
    release(ports[usize::try_from(me).unwrap() - 1]);
    let node = prepared.start(&db, runtime.handle(), holds).unwrap();
    Node { db, replica: node, kept }
}

impl Node {
    /// Whether the node serves as primary now.
    pub(crate) fn serves(&self) -> bool {
        self.replica.driver().serving().is_some()
    }

    /// The rows of `sql`, as the user Y.
    pub(crate) fn rows(&self, sql: &str) -> Result<Vec<String>, Code> {
        rows(&self.db.session("Y"), sql)
    }

    /// Stops the node and closes its database.
    pub(crate) fn stop(self) {
        self.replica.stop(&self.db).unwrap();
        self.db.close().unwrap();
    }
}

/// Makes on `db` the schema `sql` makes, authorized to `name`, unless it
/// is there already. A step `on_primary` retries may have committed it on
/// an earlier try, before its node lost its service and the try was
/// refused, and making it again would be refused as a schema that exists.
pub(crate) fn schema_once(db: &Database, name: &str, sql: &str) -> Result<(), Code> {
    let made = format!("SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = '{name}' AND SCHEMA_OWNER = '{name}'");
    if rows(&db.session(name), &made)?.is_empty() {
        db.schema(sql).map_err(|e| e.code)?;
    }
    Ok(())
}

/// Whether `s` reads the row of key `k` in `table`, whose key is K. A step
/// `on_primary` retries may have committed its rows on an earlier try,
/// before its node lost its service and the try was refused, and they are
/// not written again.
pub(crate) fn holds_key(s: &Session, table: &str, k: impl std::fmt::Display) -> Result<bool, Code> {
    Ok(!rows(s, &format!("SELECT K FROM {table} WHERE K = {k}"))?.is_empty())
}

/// The node of `nodes` serving as primary, once one does and its writes
/// commit, a schema of `name` and a number made there.
pub(crate) fn primary<'a>(nodes: &'a [Node], name: &str) -> &'a Node {
    let (mut found, mut tried) = (None, 0_u32);
    assert!(
        eventually(|| {
            tried += 1;
            found = nodes.iter().find(|n| n.serves());
            found.is_some_and(|n| n.db.schema(&format!("CREATE SCHEMA AUTHORIZATION {name}{tried}")).is_ok())
        }),
        "no node serves and commits: {:?}",
        nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
    );
    found.unwrap()
}

/// Does `work` on the node of `nodes` serving as primary, again on the
/// one serving if a view change deposed it meanwhile (SQLCODE -917) or
/// its service ended under the work (SQLCODE -919), until it is done. It returns the node it was done on.
pub(crate) fn on_primary(nodes: &[Node], work: impl Fn(&Database) -> Result<(), Code>) -> &Node {
    let mut done = None;
    assert!(
        eventually(|| {
            let Some(node) = nodes.iter().find(|n| n.serves()) else { return false };
            match work(&node.db) {
                Ok(()) => {
                    done = Some(node);
                    true
                }
                Err(Code::TransactionState | Code::Connection) => false,
                Err(e) => panic!("{e:?}"),
            }
        }),
        "no node serves and commits: {:?}",
        nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
    );
    done.unwrap()
}

/// `node`'s own APPLIED_LSN and COMMITTED_LSN, as `applied,committed`.
fn own_positions(node: &Node) -> String {
    let own = "SELECT APPLIED_LSN, COMMITTED_LSN FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'YES'";
    rows(&node.db.session("OWNER"), own).ok().and_then(|r| r.first().cloned()).unwrap_or_default()
}

/// The applied and committed positions `node` shows of itself.
fn positions_of(node: &Node) -> Option<(u64, u64)> {
    let at = own_positions(node);
    let (applied, committed) = at.split_once(',')?;
    Some((applied.parse().ok()?, committed.parse().ok()?))
}

/// Whether each of `nodes` applied the log through where `primary` has
/// it committed, the primary through there at least, as it applies what
/// it appends before it is committed, and each knows the log committed
/// through some of what it applied.
fn positioned(primary: &Node, nodes: &[Node]) -> bool {
    let Some((_, through)) = positions_of(primary) else { return false };
    through > 0
        && nodes
            .iter()
            .all(|n| positions_of(n).is_some_and(|(applied, committed)| applied >= through && committed > 0 && committed <= applied))
}

/// Verifies: [EXTENSION] RULES.md D57. Three nodes over TCP with mutual
/// TLS. One serves, its view told `serving` and `view_changed`, its links
/// to the others up, told `connected`. The rows it commits reach the
/// backups, which serve reads and refuse writes (SQLCODE -917).
/// INFORMATION_SCHEMA.REPLICAS shows the owner each member, this node,
/// the primary, the view and the links, and of the primary each member's
/// lag, none once it holds every record, while a backup shows none known
/// (RULES.md D1489). The transport keeps its contract.
/// Verifies: [EXTENSION] RULES.md D3577. Each node's own row of REPLICAS
/// shows the log position it holds and the one it knows committed, and
/// every other row neither. Caught up, every node holds the same position,
/// committed on the primary.
/// The primary stopped, a backup serves the next view and commits. The one
/// stopped, opened again from its files, follows and holds every row.
#[test]
fn nodes_replicate_over_tcp_with_mutual_tls() {
    let scratch = Scratch::new("replication-nodes");
    let pki = pki("replication-nodes-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(3);
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports), Some(&pki), &runtime, true)).collect();
    check_transport(&**primary(&nodes, "X").replica.transport(), ReplicaId(9));
    let first = on_primary(&nodes, |db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            db.create_user("OWNER", b"x").map_err(|e| e.code)?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        schema_once(db, "Y", "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)")?;
        let s = db.session("Y");
        if holds_key(&s, "T", 1)? {
            return Ok(());
        }
        s.run("INSERT INTO T VALUES (1), (2)").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    let me = usize::try_from(first.replica.transport().me().0).unwrap() - 1;
    for backup in nodes.iter().filter(|n| !n.serves()) {
        assert!(eventually(|| backup.rows("SELECT K FROM T ORDER BY K") == Ok(vec!["1".into(), "2".into()])), "{:?}", backup.kept.all());
        let writer = backup.db.session("Y");
        assert_eq!(writer.run("INSERT INTO T VALUES (9)").err().map(|e| e.code), Some(Code::TransactionState), "a backup takes no change");
    }
    let shown = "SELECT MEMBER, IS_SELF, ROLE, IS_CONNECTED FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    let expected: Vec<String> = (1..=3)
        .map(|m| format!("{m},{},{},YES", if m == me + 1 { "YES" } else { "NO" }, if m == me + 1 { "PRIMARY" } else { "BACKUP" }))
        .collect();
    let owner = first.db.session("OWNER");
    assert!(eventually(|| rows(&owner, shown) == Ok(expected.clone())), "{:?}", rows(&owner, shown));
    assert_eq!(rows(&first.db.session("Y"), shown), Ok(Vec::new()), "the owner's alone");
    let lag = "SELECT MEMBER, COALESCE(LAG_LSN, -1), COALESCE(LAG_MS, -1) FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    let caught_up: Vec<String> = (1..=3).map(|m| format!("{m},0,0")).collect();
    assert!(eventually(|| rows(&owner, lag) == Ok(caught_up.clone())), "{:?}", rows(&owner, lag));
    let backup = nodes.iter().find(|n| !n.serves()).unwrap();
    let unknown: Vec<String> = (1..=3).map(|m| format!("{m},-1,-1")).collect();
    assert_eq!(rows(&backup.db.session("OWNER"), lag), Ok(unknown), "a backup knows no lag");
    // [EXTENSION] RULES.md D3577. Each node shows its own positions, and
    // none of another's. Caught up, every node applied the log through
    // where the primary has it committed, and each knows it committed
    // through some of what it applied.
    let placed = "SELECT IS_SELF FROM INFORMATION_SCHEMA.REPLICAS WHERE APPLIED_LSN IS NOT NULL AND COMMITTED_LSN IS NOT NULL";
    for node in &nodes {
        assert_eq!(rows(&node.db.session("OWNER"), placed), Ok(vec!["YES".to_owned()]), "its own row alone");
    }
    assert!(eventually(|| positioned(first, &nodes)), "{:?}", nodes.iter().map(own_positions).collect::<Vec<_>>());
    let events = first.kept.all();
    assert!(events.iter().any(|e| e.contains("Serving { view:")) && events.iter().any(|e| e.contains("ViewChanged")), "{events:?}");
    assert!(events.iter().any(|e| e.contains("Connected { member:")), "{events:?}");
    drop(owner);

    nodes.remove(me).stop();
    let promoted = eventually(|| nodes.iter().any(Node::serves));
    assert!(promoted, "a backup serves the next view: {:?}", nodes[0].kept.all());
    let serving = nodes.iter().find(|n| n.serves()).unwrap();
    assert!(eventually(|| {
        let s = serving.db.session("Y");
        s.run("INSERT INTO T VALUES (3)").is_ok() && s.commit().is_ok()
    }));
    let again = start(&scratch, (u32::try_from(me).unwrap() + 1, &ports), Some(&pki), &runtime, false);
    let heard = "SELECT MEMBER, ROLE, VIEW_NUMBER, IS_CONNECTED, LAST_HEARD_MS FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    assert!(
        eventually(|| again.rows("SELECT K FROM T ORDER BY K") == Ok(vec!["1".into(), "2".into(), "3".into()])),
        "{:?} {:?} {:?}",
        rows(&again.db.session("OWNER"), heard),
        rows(&serving.db.session("OWNER"), heard),
        again.kept.all()
    );
    assert!(!again.serves(), "a backup now");
    again.stop();
    for node in nodes {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D57. A member whose certificate another
/// authority signed is refused by the other's listener, told
/// `connection_refused` for TLS, and its own listener refuses the other,
/// whose link is told `disconnected` for TLS. No link comes up between
/// them. The group in the clear (REPLICATION.TLS OFF) links all the same,
/// one of its nodes serves, and REPLICAS shows both links up.
#[test]
fn a_member_of_another_authority_is_refused() {
    let scratch = Scratch::new("replication-authority");
    let (pki, other) = (pki("replication-authority-pki"), pki("replication-authority-other"));
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let secured_ports = ports(2);
    let first = start(&scratch, (1, &secured_ports), Some(&pki), &runtime, true);
    let stranger = start(&scratch, (2, &secured_ports), Some(&other), &runtime, true);
    let told = |node: &Node, change: &str| node.kept.all().iter().any(|e| e.contains(change) && e.contains("TLS"));
    assert!(eventually(|| told(&first, "Disconnected") && told(&first, "ConnectionRefused")), "{:?}", first.kept.all());
    assert!(eventually(|| told(&stranger, "Disconnected") && told(&stranger, "ConnectionRefused")), "{:?}", stranger.kept.all());
    assert!(!first.kept.all().iter().any(|e| e.contains("Connected { member")), "no link came up: {:?}", first.kept.all());
    stranger.stop();
    first.stop();

    let plain = Scratch::new("replication-plain");
    let plain_ports = ports(2);
    let nodes: Vec<Node> = (1..=2).map(|me| start(&plain, (me, &plain_ports), None, &runtime, true)).collect();
    let serving = primary(&nodes, "X");
    serving.db.create_user("OWNER", b"x").unwrap();
    serving.db.set_owner("OWNER").unwrap();
    let shown = "SELECT MEMBER, IS_CONNECTED FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    assert!(eventually(|| rows(&serving.db.session("OWNER"), shown) == Ok(vec!["1,YES".into(), "2,YES".into()])));
    for node in nodes {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D57 [VRR §7]. A group of three nodes in
/// the clear reconfigured by the owner on the primary, ALTER DATABASE
/// REPLICATION MEMBERS, to four. The statement returns once the group
/// commits it, told `epoch_entered`. A fourth node started with settings
/// naming the four joins by recovery and holds every row. REPLICAS on
/// every node shows the four members at one epoch, 1 or later as an
/// election under load may raise it. Reconfigured to three again without
/// the second node, that node is told `removed`, its database serving
/// nothing (SQLCODE -917, a read too). REPLICAS shows three members at one
/// epoch past that, and a row committed after reaches the fourth node. A
/// member list malformed is refused (-103), and a backup refuses the
/// statement (-917).
#[test]
fn nodes_are_added_and_removed_by_reconfiguration() {
    let scratch = Scratch::new("replication-reconfigure");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let ports = ports(4);
    let members =
        |which: &[usize]| -> String { which.iter().map(|&i| format!("{}=localhost:{}", i + 1, ports[i])).collect::<Vec<_>>().join(",") };
    let mut nodes: Vec<Node> = (1..=3).map(|me| start(&scratch, (me, &ports[..3]), None, &runtime, true)).collect();
    let first = primary(&nodes, "X");
    first.db.create_user("OWNER", b"x").unwrap();
    first.db.set_owner("OWNER").unwrap();
    // Under load a backup may miss its primary's heartbeats and another
    // node serve, so each change goes to whichever node serves as it is
    // made.
    on_primary(&nodes, |db| schema_once(db, "Y", "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)"));
    on_primary(&nodes, |db| {
        let s = db.session("Y");
        if holds_key(&s, "T", 1)? {
            return Ok(());
        }
        s.run("INSERT INTO T VALUES (1), (2)").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    let malformed = first.db.session("OWNER").run("ALTER DATABASE REPLICATION MEMBERS '1=localhost'");
    assert_eq!(malformed.err().map(|e| e.code), Some(Code::SyntaxRule), "malformed");
    let grown = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&[0, 1, 2, 3]));
    let changed = on_primary(&nodes, |db| db.session("OWNER").run(&grown).map(drop).map_err(|e| e.code));
    assert!(eventually(|| changed.kept.all().iter().any(|e| e.contains("EpochEntered { epoch: 1"))), "{:?}", changed.kept.all());
    let fourth = start(&scratch, (4, &ports), None, &runtime, false);
    assert!(eventually(|| fourth.rows("SELECT K FROM T ORDER BY K") == Ok(vec!["1".into(), "2".into()])), "{:?}", fourth.kept.all());
    nodes.push(fourth);
    let shown = "SELECT MEMBER, EPOCH FROM INFORMATION_SCHEMA.REPLICAS ORDER BY MEMBER";
    // An election while the fourth joins may raise the epoch past 1, so
    // each node is asked for the four members at one epoch of 1 or more.
    for node in &nodes {
        let why = || node.db.session("OWNER").open_cursor(shown).err().map(|e| e.to_string());
        assert!(
            eventually(|| rows(&node.db.session("OWNER"), shown).is_ok_and(|r| at_one_epoch(&r, &["1", "2", "3", "4"], 1))),
            "{:?} {:?}",
            rows(&node.db.session("OWNER"), shown),
            why()
        );
    }

    let kept: Vec<usize> = (0..4).filter(|&i| i != 1).collect();
    let serving = nodes.iter().find(|n| n.serves()).expect("a primary of epoch 1");
    eprintln!(
        "SERVING me={:?} members={:?} events={:?}",
        serving.replica.transport().me(),
        serving.replica.transport().members(),
        serving.kept.all()
    );
    // The primary may be deposed as the members settle, so the change goes
    // to whichever node serves when it is made.
    let change = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", members(&kept));
    on_primary(&nodes, |db| db.session("OWNER").run(&change).map(drop).map_err(|e| e.code));
    let second = nodes.iter().find(|n| n.replica.transport().me() == ReplicaId(2)).unwrap();
    assert!(eventually(|| second.kept.all().iter().any(|e| e.contains("Removed"))), "{:?}", second.kept.all());
    assert_eq!(second.rows("SELECT K FROM T").err(), Some(Code::TransactionState), "retired: not even a read");
    // Elections while the members settle may raise the epoch past 2, so
    // each node is asked for members 1, 3 and 4 at one epoch of 2 or more.
    for node in nodes.iter().filter(|n| n.replica.transport().me() != ReplicaId(2)) {
        let seen = || rows(&node.db.session("OWNER"), shown);
        assert!(eventually(|| seen().is_ok_and(|r| at_one_epoch(&r, &["1", "3", "4"], 2))), "{:?}", seen());
    }
    on_primary(&nodes, |db| {
        let s = db.session("Y");
        if holds_key(&s, "T", 3)? {
            return Ok(());
        }
        s.run("INSERT INTO T VALUES (3)").map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    let fourth = nodes.iter().find(|n| n.replica.transport().me() == ReplicaId(4)).unwrap();
    assert!(
        eventually(|| fourth.rows("SELECT K FROM T ORDER BY K") == Ok(vec!["1".into(), "2".into(), "3".into()])),
        "{:?}",
        fourth.kept.all()
    );
    // A backup refuses a change. A node found not serving may serve by the
    // time it runs the change, which then takes the members it has. So
    // nodes not serving are asked until one refuses.
    let backups = nodes.iter().filter(|n| n.replica.transport().me() != ReplicaId(2));
    let refusing = |n: &Node| !n.serves() && n.db.session("OWNER").run(&change).err().map(|e| e.code) == Some(Code::TransactionState);
    assert!(eventually(|| backups.clone().any(refusing)), "a backup takes no change");
    for node in nodes {
        node.stop();
    }
}

/// Whether the rows of REPLICAS name `named` alone, all at one epoch of
/// `least` or more.
pub(crate) fn at_one_epoch(rows: &[String], named: &[&str], least: u64) -> bool {
    let parts: Vec<(&str, u64)> = rows.iter().filter_map(|r| r.split_once(',')).map(|(m, e)| (m, e.parse().unwrap_or(0))).collect();
    let members: Vec<&str> = parts.iter().map(|p| p.0).collect();
    let epoch = parts.first().map_or(0, |p| p.1);
    members == named && epoch >= least && parts.iter().all(|p| p.1 == epoch)
}

/// Verifies: [DESIGN] RULES.md D4286. A wait on progress outlasts its
/// bound while what it watches keeps moving, and comes true once the work
/// is done. Without the bound begun again at each move, it fails at the
/// bound, as the spread tests failed on a slow host while every member
/// still applied the log.
#[test]
fn a_wait_on_progress_outlasts_its_bound_while_the_progress_moves() {
    let bound = Duration::from_millis(300);
    let (began, mut step) = (Instant::now(), 0_u32);
    let progress = || {
        step += 1;
        step
    };
    assert!(moving_within(bound, progress, || began.elapsed() > bound.saturating_mul(2)));
}

/// Verifies: [DESIGN] RULES.md D4286. A wait on progress whose progress
/// stands still fails once its bound passes, as a member truly stuck fails
/// the spread tests, and one whose progress never ends fails at its
/// bounds' most.
#[test]
fn a_wait_on_progress_fails_at_its_bound_while_the_progress_stands() {
    let bound = Duration::from_millis(100);
    assert!(!moving_within(bound, || 0_u32, || false));
    let mut step = 0_u32;
    assert!(!moving_within(
        bound,
        || {
            step += 1;
            step
        },
        || false
    ));
}
