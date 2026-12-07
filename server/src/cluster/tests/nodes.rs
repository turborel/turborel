//! The three kinds of node of a cluster in one process (RULES.md D3106,
//! D3107): three log nodes, a page node keeping two ranges, and compute
//! nodes writing them, each range on its own.

use std::sync::Arc;
use std::time::Duration;

use turborel::backup::DirectoryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::compute::{ComputeConfig, ComputeNode};
use super::super::logs::LogNode;
use super::super::pages::{PageNode, PagesConfig, RangeSeed};
use super::super::stores::RangeStores;
use super::{addresses, configured, eventually, listening_at, log_node_ticking, node_ports};
use crate::settings::REPLICATION_TLS;
use crate::settings::cluster::{DROP_RANGES, RANGES};

/// The log nodes, by number.
pub(super) type LogNodes = std::collections::BTreeMap<turborel_replication::ReplicaId, String>;

/// The tick of the nodes, REPLICATION.TICK_MS's default. A view timeout
/// and a writer's wait are counted in ticks, a second and ten seconds at
/// this one, so a machine loaded with other tests that holds a node's
/// threads back for a moment is no lost primary and no node gone, as it is
/// none to a node serving at the default.
pub(super) const TICK: Duration = Duration::from_millis(100);

/// The three log nodes `log_nodes` names, kept under `scratch`, on
/// `runtime`, each ticking every `TICK`.
pub(super) fn log_service(scratch: &Scratch, runtime: &tokio::runtime::Runtime, log_nodes: &LogNodes) -> Vec<(LogNode, Database)> {
    (1..=3).map(|me| log_node_ticking(scratch, runtime, (me, log_nodes), (TICK, None))).collect()
}

/// A compute node writing `range` over `log_nodes` and `page`, and its
/// database.
pub(super) fn compute(range: u64, log_nodes: &LogNodes, page: &str) -> (ComputeNode, Database) {
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    (ComputeNode::start(&db, &compute_config(range, log_nodes, page)).unwrap(), db)
}

/// How a compute node or a follower of `range` over `log_nodes` and `page`
/// is made.
pub(super) fn compute_config(range: u64, log_nodes: &LogNodes, page: &str) -> ComputeConfig {
    ComputeConfig {
        range,
        log_nodes: log_nodes.clone(),
        page_nodes: vec![page.to_owned()],
        address: format!("compute{range}:7400"),
        link: String::new(),
        tick: TICK,
        log_wait: TICK.saturating_mul(100),
        patience: Duration::from_secs(30),
        cache_bytes: 16 << 20,
        request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
    }
}

/// A page node keeping ranges 1 and 2 at `listen`, its store in
/// `scratch`, and its database.
pub(super) fn page_node(scratch: &Scratch, runtime: &tokio::runtime::Handle, listen: &str, log_nodes: &LogNodes) -> (PageNode, Database) {
    page_node_of(scratch, runtime, (listen, log_nodes), (&[1, 2], None))
}

/// A page node keeping `ranges` at `listen`, a range made new seeded as
/// `seed` says, its store in `scratch`, and its database, its settings
/// naming `ranges`.
pub(super) fn page_node_of(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    (listen, log_nodes): (&str, &LogNodes),
    (ranges, seed): (&[u64], Option<RangeSeed>),
) -> (PageNode, Database) {
    page_node_dropping(scratch, runtime, (listen, log_nodes), (ranges, seed), "")
}

/// A page node as `page_node_of` makes it, its CLUSTER.DROP_RANGES
/// `dropped` as it starts.
pub(super) fn page_node_dropping(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    (listen, log_nodes): (&str, &LogNodes),
    (ranges, seed): (&[u64], Option<RangeSeed>),
    dropped: &str,
) -> (PageNode, Database) {
    let named: Vec<String> = ranges.iter().map(u64::to_string).collect();
    let page_db = configured(&[(REPLICATION_TLS, "OFF"), (RANGES, &named.join(",")), (DROP_RANGES, dropped)]);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    page_db.open_files(&fs, std::path::Path::new("/pages"), &OpenOptions::default()).unwrap();
    let store = Arc::new(RangeStores::new(Arc::new(DirectoryTarget::new("store", &scratch.path("store")).unwrap()), "store"));
    let config = PagesConfig {
        listen: listen.to_owned(),
        ranges: ranges.to_vec(),
        log_nodes: log_nodes.clone(),
        tick: TICK,
        log_wait: Duration::from_secs(10),
        keep_seconds: 3600,
        cache_bytes: 16 << 20,
        request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        seed,
        records: None,
    };
    (PageNode::start(&page_db, runtime, store, config).unwrap(), page_db)
}

/// Verifies: [EXTENSION] RULES.md D3105, D3106, D3107. A page node keeps
/// two ranges, each made in the log service, followed and checkpointed.
/// A compute node for each opens its range from the page node and writes
/// it, each committing on its own. The writer of range 1 stopped, another
/// started in its place holds every row committed, with nothing moved but
/// the pages it reads, and writes on. The page node follows both ranges.
#[test]
fn compute_nodes_write_ranges_kept_by_a_page_node() {
    let scratch = Scratch::new("compute_nodes");
    // Two I/O threads on purpose, for every node: a race between links
    // and the work of a node shows here first, as a link that opened a
    // group before its creation did (RULES.md D3103).
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs = log_service(&scratch, &runtime, &log_nodes);
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, _page_db) = page_node(&scratch, runtime.handle(), &listen, &log_nodes);
    assert!(
        eventually(|| pages.replayed(1).is_some() && pages.replayed(2).is_some()),
        "both ranges are opened: {:?}",
        (pages.failure(1), pages.failure(2))
    );

    let (one, one_db) = compute(1, &log_nodes, &listen);
    let (two, two_db) = compute(2, &log_nodes, &listen);
    for (db, n) in [(&one_db, 1_u64), (&two_db, 2_u64)] {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
        let s = db.session("APP");
        s.run(&format!("INSERT INTO T VALUES ({n}), ({n}0)")).unwrap();
        s.commit().unwrap();
    }
    assert_eq!(rows(&two_db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["2", "20"]);
    let epoch = one.epoch();
    one.stop();
    drop(one_db.close());

    let (again, again_db) = compute(1, &log_nodes, &listen);
    assert!(again.epoch() > epoch);
    let s = again_db.session("APP");
    assert_eq!(rows(&s, "SELECT K FROM T ORDER BY K").unwrap(), ["1", "10"]);
    s.run("INSERT INTO T VALUES (100)").unwrap();
    s.commit().unwrap();
    assert!(
        eventually(|| { pages.database(1).is_some_and(|db| rows(&db.session("APP"), "SELECT COUNT(*) FROM T").is_ok_and(|r| r == ["3"])) }),
        "the page node follows range 1"
    );
    again.stop();
    two.stop();
    drop(again_db.close());
    drop(two_db.close());
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}
