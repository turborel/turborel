//! Ranges changed while the nodes run (RULES.md D3602 to D3606): a range
//! taken on, let go and taken on again, and dropped, by the page node's
//! calls and by its settings; the writer of a range dropped stopping; and
//! a follower serving a range's reads as its writer commits.

use std::sync::{Arc, Mutex};

use turborel::db::Database;
use turborel::error::SqlState;
use turborel::value::Value;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::client::LogClient;
use super::super::follower::{FollowConfig, FollowerNode};
use super::super::pages::RangeState;
use super::nodes::{TICK, compute, compute_config, page_node_of};
use super::restarted::named_under;
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::settings::REPLICATION_TLS;
use crate::settings::cluster::{DROP_RANGES, RANGES};

/// Commits `rows` into APP.T of `db`, made if `make`.
fn committed(db: &Database, make: bool, values: &[i64]) {
    if make {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    }
    let s = db.session("APP");
    for k in values {
        s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
    }
    s.commit().unwrap();
}

/// The number of rows of APP.T in `db`, if it can be read.
fn count(db: &Database) -> Option<String> {
    rows(&db.session("APP"), "SELECT COUNT(*) FROM T").ok().and_then(|r| r.into_iter().next())
}

/// What a node's stop was told, kept.
fn stops(db: &Database) -> Arc<Mutex<Vec<String>>> {
    let told = Arc::new(Mutex::new(Vec::new()));
    let keeping = Arc::clone(&told);
    db.on_host_stop(Arc::new(move |why: &str| keeping.lock().unwrap().push(why.to_owned()))).unwrap();
    told
}

/// Three log nodes and a page node keeping range 1, at small scale.
struct Cluster {
    scratch: Scratch,
    _runtime: tokio::runtime::Runtime,
    log_nodes: super::nodes::LogNodes,
    logs: Vec<(super::super::logs::LogNode, Database)>,
    listen: String,
    pages: super::super::pages::PageNode,
    page_db: Database,
}

impl Cluster {
    /// The cluster, its files in a scratch directory named `name`.
    fn new(name: &str) -> Cluster {
        let scratch = Scratch::new(name);
        let runtime = crate::runtime::runtime(Some(2)).unwrap();
        let ports = node_ports(4);
        let log_nodes = addresses(&ports[..3]);
        let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
        let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
        let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], None));
        Cluster { scratch, _runtime: runtime, log_nodes, logs, listen, pages, page_db }
    }

    /// Whether every log node holds `range`'s group, or none does.
    fn held_everywhere(&self, range: u64, held: bool) -> bool {
        self.logs.iter().all(|(node, _)| node.groups().contains(&range) == held)
    }

    /// Stops every node.
    fn stop(self) {
        self.pages.stop();
        for (node, _) in &self.logs {
            node.stop();
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D3601, D3602, D3603, D3605, D3607. A
/// page node keeping range 1 takes on range 2 while it runs, which is made
/// and opened, showing OPENING until it is KEPT, and a compute node writes
/// it. Let go, it is closed with its log and pages kept, and taken on again
/// it holds every row. Dropped, its group is gone from every log node,
/// its objects from the store, and its writer stops, told the range was
/// dropped. A drop asked again is whole already.
#[test]
fn ranges_are_taken_on_let_go_and_dropped_live() {
    let c = Cluster::new("ranges_live");
    let pages = &c.pages;
    pages.keep(&c.page_db, 2, None).unwrap();
    assert!(pages.states().contains(&(2, RangeState::Opening)) || pages.replayed(2).is_some());
    assert!(eventually(|| pages.replayed(2).is_some()), "range 2 is opened: {:?}", pages.failure(2));
    assert!(pages.states().contains(&(2, RangeState::Kept)));

    let (two, two_db) = compute(2, &c.log_nodes, &c.listen);
    committed(&two_db, true, &[1, 2, 3]);
    let follows = || pages.database(2).as_ref().and_then(count).as_deref() == Some("3");
    assert!(eventually(follows), "the page node follows range 2");
    pages.let_go(2);
    assert_eq!(pages.replayed(2), None);
    assert!(c.held_everywhere(2, true), "its log is kept");
    pages.keep(&c.page_db, 2, None).unwrap();
    assert!(eventually(follows), "taken on again, it holds every row");

    let told = stops(&two_db);
    assert!(pages.drop_range(2).unwrap(), "dropped whole");
    assert!(c.held_everywhere(2, false), "its group is gone");
    assert!(!named_under(&c.scratch.path("store"), "range2"), "its objects are gone from the store");
    assert!(pages.drop_range(2).unwrap(), "asked again");
    let client = LogClient::new(2, &c.log_nodes, None, (TICK.saturating_mul(100), TICK));
    assert!(client.held_by_none());
    let stopped = || told.lock().unwrap().iter().any(|why| why.contains("range 2 was dropped"));
    assert!(eventually(stopped), "its writer stops: {:?}", told.lock().unwrap());
    two.stop();
    drop(two_db.close());
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3602, D3603. A page node's settings
/// change its ranges while it runs. CLUSTER.RANGES naming range 3 takes it
/// on, CLUSTER.DROP_RANGES naming it too is refused and nothing changes,
/// and once CLUSTER.RANGES names it no more it is dropped. A range taken on
/// by a call is not let go while the settings stay as they were, and is
/// let go once they change without naming it.
#[test]
fn a_page_nodes_settings_take_on_and_drop_ranges() {
    let c = Cluster::new("ranges_settings");
    let (pages, page_db) = (&c.pages, &c.page_db);
    pages.keep(page_db, 2, None).unwrap();
    assert!(eventually(|| pages.replayed(2).is_some()), "range 2 is opened: {:?}", pages.failure(2));
    std::thread::sleep(TICK.saturating_mul(10));
    assert!(pages.replayed(2).is_some(), "the watch leaves it");
    page_db.set_setting(RANGES, &Value::Char("1,3".into())).unwrap();
    assert!(eventually(|| pages.replayed(3).is_some()), "range 3 is taken on: {:?}", pages.failure(3));
    assert_eq!(pages.replayed(2), None, "range 2 is let go");
    page_db.set_setting(DROP_RANGES, &Value::Char("3".into())).unwrap();
    assert_eq!(pages.reconcile(page_db).unwrap_err().code, turborel::error::Code::Api, "named by both");
    assert!(pages.replayed(3).is_some(), "nothing changed");
    page_db.set_setting(RANGES, &Value::Char("1".into())).unwrap();
    assert!(eventually(|| c.held_everywhere(3, false)), "range 3 is dropped");
    assert_eq!(pages.states().iter().map(|(range, _)| *range).collect::<Vec<_>>(), [1]);
    c.stop();
}

/// Verifies: [EXTENSION] RULES.md D3606. A follower of range 1 opens from
/// the page node and holds every row committed before it started, then
/// every row its writer commits after, within a few ticks. A change on it
/// is refused as on a replica following, SQLSTATE 25000, and it claims
/// nothing, so the writer goes on writing.
#[test]
fn a_follower_serves_a_ranges_reads() {
    let scratch = Scratch::new("ranges_follower");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, _page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], None));
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is opened: {:?}", pages.failure(1));
    let (writer, writer_db) = compute(1, &log_nodes, &listen);
    committed(&writer_db, true, &[1, 2]);

    let follower_db = configured(&[(REPLICATION_TLS, "OFF")]);
    let follower = FollowerNode::start(&follower_db, &compute_config(1, &log_nodes, &listen), (&FollowConfig::default(), None)).unwrap();
    assert_eq!(count(&follower_db).as_deref(), Some("2"), "every commit before it started");
    committed(&writer_db, false, &[3]);
    assert!(eventually(|| count(&follower_db).as_deref() == Some("3")), "it follows the writer");
    let refused = follower_db.session("APP").run("INSERT INTO T VALUES (9)").unwrap_err();
    assert_eq!(refused.sqlstate(), SqlState::INVALID_TRANSACTION_STATE, "{refused}");
    committed(&writer_db, false, &[4]);
    assert!(eventually(|| count(&follower_db).as_deref() == Some("4")), "the writer goes on");
    assert!(follower.replayed().0 > 0);
    follower.stop();
    drop(follower_db.close());
    writer.stop();
    drop(writer_db.close());
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}
