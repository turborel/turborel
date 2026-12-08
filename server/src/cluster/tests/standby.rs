//! A range's followers beside its writer (RULES.md D3740 to D3743): the
//! writer's queries spread their parts over a follower that takes them,
//! and a standby takes the range once its writer falls silent, under a
//! load of transfers that stays whole across the change.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use turborel::db::{Database, Direct};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::follower::{FollowConfig, FollowerNode};
use super::super::logs::LogNode;
use super::super::pages::PageNode;
use super::nodes::{LogNodes, compute, compute_config, log_service, page_node_of};
use super::{addresses, configured, eventually, listening_at, node_ports};
use crate::settings::REPLICATION_TLS;

/// Three log nodes and a page node keeping range 1, and a port for a
/// follower's hub.
struct Cluster {
    _scratch: Scratch,
    runtime: tokio::runtime::Runtime,
    log_nodes: LogNodes,
    logs: Vec<(LogNode, Database)>,
    pages: (PageNode, Database),
    listen: String,
    hub: String,
}

impl Cluster {
    /// The cluster started, range 1 opened.
    fn new(name: &str) -> Cluster {
        let scratch = Scratch::new(name);
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        let ports = node_ports(5);
        let log_nodes = addresses(&ports[..3]);
        let logs = log_service(&scratch, &runtime, &log_nodes);
        let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
        let pages = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], None));
        assert!(eventually(|| pages.0.replayed(1).is_some()), "range 1 is opened: {:?}", pages.0.failure(1));
        let hub = format!("127.0.0.1:{}", ports[4]);
        Cluster { _scratch: scratch, runtime, log_nodes, logs, pages, listen, hub }
    }

    /// A follower of range 1 doing as `follow` says, and its database.
    fn follower(&self, follow: &FollowConfig) -> (FollowerNode, Database) {
        let db = configured(&[(REPLICATION_TLS, "OFF")]);
        let config = compute_config(1, &self.log_nodes, &self.listen);
        (FollowerNode::start(&db, &config, (follow, Some(self.runtime.handle()))).unwrap(), db)
    }

    /// Stops the page node and the log nodes.
    fn stop(self) {
        self.pages.0.stop();
        for (node, _) in &self.logs {
            node.stop();
        }
    }
}

/// What a session reading in parts of few morsels sets, so even a small
/// table is read in many morsels on two threads, its links counted as
/// costing nothing, so its parts spread, each member asked for two threads.
pub(super) const PARTS: [&str; 5] = [
    "SET EXECUTOR.MORSEL_ROWS = 64",
    "SET EXECUTOR.PARALLEL_MIN_ROWS = 0",
    "SET EXECUTOR.DEGREE = 2",
    "SET EXECUTOR.SPREAD_MORSEL_COST = 0",
    "SET EXECUTOR.SPREAD_WORKERS = 2",
];

/// The query compared, spread and not.
pub(super) const QUERY: &str = "SELECT G, COUNT(*), SUM(V) FROM R WHERE V < 900 GROUP BY G ORDER BY G";

/// A session of APP on `db` reading in parts, spread over at most
/// `members` members.
pub(super) fn reader(db: &Database, members: usize) -> turborel::db::Session {
    let s = db.session("APP");
    for set in PARTS {
        s.run(set).unwrap();
    }
    s.run(&format!("SET EXECUTOR.SPREAD_MEMBERS = {members}")).unwrap();
    s
}

/// The lines `explain` gives in `s`, run as a direct statement.
pub(super) fn shown(s: &turborel::db::Session, explain: &str) -> String {
    let Direct::Rows(mut c) = s.direct(explain).unwrap() else { return String::new() };
    let mut lines = Vec::new();
    while let Some(r) = c.fetch().unwrap() {
        lines.push(r.iter().map(ToString::to_string).collect::<String>());
    }
    lines.join("\n")
}

/// Verifies: [EXTENSION] RULES.md D3740, D3741. A follower taking parts
/// tells the log nodes so, and the writer, given a runtime, offers it to
/// its queries. With EXECUTOR.SPREAD_MEMBERS = 2 the writer's EXPLAIN shows
/// the part spread over up to 2 members, its EXPLAIN ANALYZE that a member
/// gave morsels, and its rows are those read alone.
#[test]
fn a_writers_queries_spread_over_its_followers() {
    let cluster = Cluster::new("standby_spread");
    let (one, one_db) = compute(1, &cluster.log_nodes, &cluster.listen);
    one.spread(cluster.runtime.handle()).unwrap();
    filled(&one_db);
    spreads(&cluster, &one_db);
    one.stop();
    drop(one_db.close());
    cluster.stop();
}

/// Verifies: [EXTENSION] RULES.md D4285, D3741. A writer whose claim is
/// the last of its range's log, as one that took a range another writer
/// filled and has written nothing since, spreads its queries over its
/// follower as a writer that wrote last does. Its snapshot's position is
/// the claim's, which the follower replays nothing at. The follower read
/// the log through the claim and found no record past those it replayed,
/// so it has replayed through the claim and serves the part. A regression
/// test: a follower that waited for a record there declined every part,
/// and every morsel was read on the writer.
#[test]
fn a_writer_whose_claim_ends_its_log_spreads_over_its_followers() {
    let cluster = Cluster::new("standby_claimed");
    let (before, before_db) = compute(1, &cluster.log_nodes, &cluster.listen);
    filled(&before_db);
    before.stop();
    drop(before_db.close());
    let (one, one_db) = compute(1, &cluster.log_nodes, &cluster.listen);
    one.spread(cluster.runtime.handle()).unwrap();
    spreads(&cluster, &one_db);
    one.stop();
    drop(one_db.close());
    cluster.stop();
}

/// Makes APP.R on `db`, 3000 rows in 11 groups.
fn filled(db: &Database) {
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE R (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER)").unwrap();
    let s = db.session("APP");
    for first in (0_i64..3_000_i64).step_by(500) {
        let values: Vec<String> =
            (first..first.saturating_add(500)).map(|k| format!("({k}, {}, {})", k % 11_i64, k.saturating_mul(37) % 3_000_i64)).collect();
        s.run(&format!("INSERT INTO R VALUES {}", values.join(", "))).unwrap();
    }
    s.commit().unwrap();
}

/// Starts a follower of range 1 taking parts, and checks that the query
/// of `db`, its writer, run with EXECUTOR.SPREAD_MEMBERS = 2, shows in
/// its EXPLAIN the part spread over up to 2 members, in its EXPLAIN
/// ANALYZE that a member gave morsels, and gives the rows read alone.
fn spreads(cluster: &Cluster, db: &Database) {
    let follow = FollowConfig { listen: Some(listening_at(&cluster.hub)), standby: false };
    let (follower, follower_db) = cluster.follower(&follow);
    let alone = rows(&reader(db, 0), QUERY).unwrap();
    assert_eq!(alone.len(), 11);
    let spread = reader(db, 2);
    let plan = shown(&spread, &format!("EXPLAIN {QUERY}"));
    assert!(plan.contains("spread over up to 2 members"), "{plan}");
    let gave = || shown(&spread, &format!("EXPLAIN ANALYZE {QUERY}")).contains("morsels on members=");
    assert!(eventually(gave), "the follower gave morsels: {}", shown(&spread, &format!("EXPLAIN ANALYZE {QUERY}")));
    assert_eq!(rows(&spread, QUERY).unwrap(), alone, "the same rows spread");
    assert!(follower.epoch().is_none(), "a follower not standing by takes nothing");
    follower.stop();
    drop(follower_db.close());
}

/// The accounts of the transfers and the balance each begins with.
const ACCOUNTS: i64 = 10;

/// Makes APP.A, `ACCOUNTS` accounts of 100 each, and APP.L, the ledger of
/// transfers, on `db`.
fn accounts(db: &Database) {
    db.schema(
        "CREATE SCHEMA AUTHORIZATION APP \
         CREATE TABLE A (K INTEGER NOT NULL PRIMARY KEY, BAL INTEGER) \
         CREATE TABLE L (N INTEGER NOT NULL PRIMARY KEY, F INTEGER, T INTEGER)",
    )
    .unwrap();
    let s = db.session("APP");
    let values: Vec<String> = (0..ACCOUNTS).map(|k| format!("({k}, 100)")).collect();
    s.run(&format!("INSERT INTO A VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
}

/// Transfer `n` on `db`, from account n mod `ACCOUNTS` to the next, in one
/// transaction with its ledger row. Whether its commit was answered.
fn transfer(db: &Database, n: i64) -> bool {
    let (from, to) = (n % ACCOUNTS, n.wrapping_add(1) % ACCOUNTS);
    let s = db.session("APP");
    let done = s
        .run(&format!("UPDATE A SET BAL = BAL - 1 WHERE K = {from}"))
        .and_then(|_| s.run(&format!("UPDATE A SET BAL = BAL + 1 WHERE K = {to}")))
        .and_then(|_| s.run(&format!("INSERT INTO L VALUES ({n}, {from}, {to})")))
        .and_then(|_| s.commit());
    if done.is_err() {
        // A transaction its database no longer takes is rolled back as it can be.
        let _undone = s.rollback();
    }
    done.is_ok()
}

/// Checks on `db` that every transfer is whole and every one answered is
/// there: the balances sum to what they began with, each account's is what
/// the ledger moved, and each of `answered` is in the ledger.
fn whole(db: &Database, answered: &[i64]) {
    let s = db.session("APP");
    assert_eq!(rows(&s, "SELECT SUM(BAL) FROM A").unwrap(), [format!("{}", ACCOUNTS * 100)]);
    let moved = "SELECT COUNT(*) FROM A WHERE BAL <> 100 - (SELECT COUNT(*) FROM L WHERE F = A.K) + (SELECT COUNT(*) FROM L WHERE T = A.K)";
    assert_eq!(rows(&s, moved).unwrap(), ["0"], "each balance is what the ledger moved");
    let ledger: Vec<i64> = rows(&s, "SELECT N FROM L ORDER BY N").unwrap().iter().map(|n| n.parse().unwrap()).collect();
    let lost: Vec<&i64> = answered.iter().filter(|n| ledger.binary_search(n).is_err()).collect();
    assert!(lost.is_empty(), "every transfer answered is kept: {lost:?}");
}

/// Verifies: [EXTENSION] RULES.md D3742, D3743, D3107. A standby follower
/// of range 1 takes the range once its writer falls silent, while that
/// writer's database still runs transfers. Its claim fences the writer,
/// whose transfers then fail, and it writes from the database it followed,
/// opened nowhere again. Every transfer is whole on it, every one
/// answered on either writer is kept, and it takes more.
#[test]
fn a_standby_takes_its_range_when_the_writer_falls_silent() {
    let cluster = Cluster::new("standby_taken");
    let (one, one_db) = compute(1, &cluster.log_nodes, &cluster.listen);
    accounts(&one_db);
    let (standby, standby_db) = cluster.follower(&FollowConfig { listen: None, standby: true });
    let answered = Arc::new(Mutex::new(Vec::new()));
    let (stopping, old) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new((0_u64, 0_u64))));
    let load = {
        let (db, answered, stopping, old) = (one_db.clone(), Arc::clone(&answered), Arc::clone(&stopping), Arc::clone(&old));
        std::thread::spawn(move || {
            let mut n = 0_i64;
            while !stopping.load(Ordering::Acquire) {
                let done = transfer(&db, n);
                if done {
                    answered.lock().unwrap().push(n);
                }
                let mut counts = old.lock().unwrap();
                *counts = if done { (counts.0 + 1, counts.1) } else { (counts.0, counts.1 + 1) };
                n += 1;
            }
        })
    };
    assert!(eventually(|| old.lock().unwrap().0 >= 30), "the writer takes transfers");
    assert!(standby.epoch().is_none(), "the standby waits while the writer is heard");
    one.stop();
    assert!(eventually(|| standby.epoch().is_some()), "the standby takes the range");
    let failed = old.lock().unwrap().1;
    assert!(eventually(|| old.lock().unwrap().1 > failed), "the writer fenced fails its transfers");
    stopping.store(true, Ordering::Release);
    load.join().unwrap();
    let mut taken = answered.lock().unwrap().clone();
    let first = taken.last().copied().unwrap_or(0) + 1_000;
    for n in first..first + 20 {
        assert!(transfer(&standby_db, n), "transfer {n} on the standby");
        taken.push(n);
    }
    taken.sort_unstable();
    whole(&standby_db, &taken);
    assert!(standby.epoch().unwrap() > 0);
    standby.stop();
    drop(standby_db.close());
    drop(one_db.close());
    cluster.stop();
}
