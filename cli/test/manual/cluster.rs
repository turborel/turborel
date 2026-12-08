//! The examples of the Operator's Guide's chapter of the cluster, run as
//! printed, on a cluster in one process of three log nodes, a page node
//! keeping range 1, and a compute node writing it, each started from its
//! settings as `turboreld` starts it, linked over TCP in the clear, so
//! opened to plain links by CLUSTER.CERTIFICATES OPEN.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::{Decimal, Value};
use turborel_server::cluster::ranged::{Plain, RangeMaker};
use turborel_server::cluster::{self, Node};
use turborel_server::settings::cluster::{ADDRESS, CERTIFICATES, COMPUTE, LISTEN, LOG, LOG_NODES, NODE, OPEN, PAGE_NODES, PAGES, ROLE};
use turborel_server::settings::{self, REPLICATION_TLS, TICK_MS};
use turborel_test_support::ports::{ports, release};

use super::{Client, Example, examples};
use crate::common::Scratch;

/// The address the compute node's claim tells, as the chapter names it.
const COMPUTE_ADDRESS: &str = "compute1:7422";

/// A node of the cluster, started, and its database.
pub(super) struct Started {
    pub(super) node: Node,
    pub(super) db: Database,
}

/// A node's database, its settings declared, the links in the clear, and
/// `given` set, each a whole number or text.
pub(super) fn configured(given: &[(&str, &str)]) -> Database {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    settings::declare(&db).unwrap();
    let text = |s: &str| Value::Char(s.into());
    db.set_setting(REPLICATION_TLS, &text("OFF")).unwrap();
    // Links in the clear are taken only by nodes opened to them, as the
    // chapter tells a cluster on one machine (RULES.md D3760).
    db.set_setting(CERTIFICATES, &text(OPEN)).unwrap();
    // Ticks slow enough that a log node under a test suite's load keeps
    // hearing the others.
    db.set_setting(TICK_MS, &Value::Exact(Decimal::new(50, 0))).unwrap();
    for (name, value) in given {
        let number = value.parse::<i128>().ok().filter(|_| *name == NODE);
        db.set_setting(name, &number.map_or_else(|| text(value), |n| Value::Exact(Decimal::new(n, 0)))).unwrap();
    }
    db
}

/// The node `db`'s settings make, on `runtime`, its own database opened
/// first from `dir` if it keeps one, as `turboreld` starts a log or page
/// node; a compute node keeps none.
pub(super) fn started(db: Database, dir: Option<&Path>, runtime: &tokio::runtime::Runtime) -> Started {
    started_making(db, dir, (runtime, Arc::new(Plain::default())))
}

/// The node `started` makes, each range's database of a compute node made
/// by `maker`.
pub(super) fn started_making(
    db: Database,
    dir: Option<&Path>,
    (runtime, maker): (&tokio::runtime::Runtime, Arc<dyn RangeMaker>),
) -> Started {
    if let Some(dir) = dir {
        let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
        db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
    }
    let node = cluster::start_making(&db, dir.unwrap_or(Path::new("")), (runtime.handle(), maker)).unwrap().unwrap();
    Started { node, db }
}

impl Started {
    /// The database of range `range` this compute node writes.
    pub(super) fn range(&self, range: u64) -> Database {
        let Node::Ranges(ranges) = &self.node else { panic!("not a compute node") };
        ranges.database(range).unwrap()
    }
}

/// Makes OWNER, of the verifier `x`, the owner of `db`.
pub(super) fn owned(db: &Database) {
    db.create_user("OWNER", b"x").unwrap();
    db.set_owner("OWNER").unwrap();
}

/// The rows the query `sql` gives as OWNER on `db`, each its values
/// apart by commas, or the error it fails with.
pub(super) fn table(db: &Database, sql: &str) -> Vec<String> {
    let mut found = Vec::new();
    let session = db.session("OWNER");
    let mut cursor = match session.open_cursor(sql) {
        Ok(cursor) => cursor,
        Err(e) => return vec![e.to_string()],
    };
    loop {
        match cursor.fetch() {
            Ok(Some(row)) => found.push(row.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")),
            Ok(None) => return found,
            Err(e) => {
                found.push(e.to_string());
                return found;
            }
        }
    }
}

/// Whether `done` comes true within thirty seconds.
pub(super) fn eventually(done: impl Fn() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(30) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Verifies: [EXTENSION] RULES.md R-DOC-8, D3550, D3551, D3552, D3553,
/// D3730, D3760, D4120, D4260. The examples of the chapter of the cluster run as
/// printed, by OWNER, each node's owner and range 1's, those of CLUSTER_LOG_GROUPS on log
/// node 1, once it knows range 1's writer and a primary of its group, and
/// the views and settings on the compute node's own database, and a copy
/// or a restore in its database of range 1, its copy of range 1 as range 2
/// made by the page node.
#[test]
fn the_cluster_examples_run_as_printed() {
    let scratch = Scratch::new("manual-cluster");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let held = ports(4);
    let log_nodes: Vec<String> = held[..3].iter().enumerate().map(|(n, p)| format!("{}=127.0.0.1:{p}", n + 1)).collect();
    let log_nodes = log_nodes.join(",");
    let logs: Vec<Started> = (1..=3_u32)
        .map(|me| {
            let db = configured(&[(ROLE, LOG), (NODE, &me.to_string()), (LOG_NODES, &log_nodes)]);
            release(held[usize::try_from(me).unwrap() - 1]);
            started(db, Some(&scratch.path(&format!("log{me}"))), &runtime)
        })
        .collect();
    let listen = format!("127.0.0.1:{}", held[3]);
    let page_db = configured(&[(ROLE, PAGES), (LISTEN, &listen), (LOG_NODES, &log_nodes)]);
    release(held[3]);
    let pages = started(page_db, Some(&scratch.path("pages")), &runtime);
    owned(&pages.db);
    let open = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.CLUSTER_RANGES WHERE STATE = 'SERVING'";
    let failure = |node: &Node| if let Node::Pages(kept) = node { kept.failure(1) } else { None };
    assert!(
        eventually(|| table(&pages.db, open) == ["1"]),
        "the page node opens range 1: {:?}",
        (failure(&pages.node), table(&pages.db, open))
    );
    let given = [(ROLE, COMPUTE), (ADDRESS, COMPUTE_ADDRESS), (LOG_NODES, log_nodes.as_str()), (PAGE_NODES, listen.as_str())];
    let compute = started(configured(&given), None, &runtime);
    owned(&compute.db);
    let range = compute.range(1);
    owned(&range);
    // A session of APP's on the range makes the table of its example.
    range.create_user("APP", b"x").unwrap();
    range.schema("CREATE SCHEMA AUTHORIZATION APP").unwrap();
    for log in &logs {
        owned(&log.db);
    }
    let log_db = &logs[0].db;
    let per_node = "SELECT RANGE_ID, STATE, CLAIM_EPOCH, LOG_POSITION FROM INFORMATION_SCHEMA.CLUSTER_RANGES";
    let settled = eventually(|| table(log_db, open) == ["1"]);
    assert!(settled, "log node 1 knows the writer: {:?}", logs.iter().map(|log| table(&log.db, per_node)).collect::<Vec<_>>());

    let page = "operator/14-cluster.md";
    // The transactions over ranges shown need ranges this cluster of one
    // range has not, and run in `spanned.rs`.
    let over_ranges = |sql: &str| sql.contains("CLUSTER_TRANSACTIONS") || sql.contains("RANGES.TXNS");
    let all: Vec<Example> = examples(page).into_iter().filter(|e| !matches!(e, Example::Sql { sql, .. } if over_ranges(sql))).collect();
    for (n, example) in all.iter().enumerate() {
        let Example::Sql { sql, shown: printed } = example else { continue };
        // A client of its own for each, as CREATE DATABASE COPY runs
        // outside a transaction a query before it would have begun. The
        // views and settings are the node's, set and read in its own
        // database, and a copy or a restore is of the range, asked in its
        // database. The node serves no clients here, so the ranges it
        // is set to write are not taken on.
        let of = if sql.contains("CLUSTER_LOG_GROUPS") {
            log_db
        } else if sql.contains("INFORMATION_SCHEMA") || sql.contains("CLUSTER.RANGES") {
            &compute.db
        } else {
            &range
        };
        let user = if sql.contains("CREATE TABLE") { "APP" } else { "OWNER" };
        let mut client = Client::of(of, user);
        let shown = client.shown(sql);
        assert_eq!(Some(shown.as_str()), printed.as_deref(), "{page}, example {n}:\n{sql}");
    }
    assert_eq!(all.iter().filter(|e| matches!(e, Example::Sql { .. })).count(), 9, "it shows its examples' output");
    for each in [compute, pages].into_iter().chain(logs) {
        each.node.stop(&each.db).unwrap();
        drop(each.db.close());
    }
}
