//! The sizes and waits of a cluster's nodes that its settings give or
//! derive (RULES.md R-TEST-1, D3920, D3922, D3923).

use std::time::Duration;

use turborel::value::{Decimal, Value};
use turborel_replication::Lsn;
use turborel_test_support::Scratch;

use super::nodes::{compute_config, page_node};
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::cluster::client::LogClient;
use crate::cluster::compute::{ComputeConfig, ComputeNode};
use crate::cluster::pages_target::COPY_WAITS;
use crate::replication::Asking;
use crate::settings::REPLICATION_TLS;
use crate::settings::cluster::{DEFAULT_REQUEST_BYTES, LISTEN, LOG_NODES, LOG_WAIT_MS, NODE, PAGE_NODES, RANGES, REQUEST_BYTES};

/// Verifies: [EXTENSION] RULES.md D3922. CLUSTER.REQUEST_BYTES is what a
/// node's client asks the log nodes for at once: of ten records of 100
/// bytes, a read asking 250 bytes gives three, the one passing the bytes
/// among them, and one asking the default gives all ten. A read asking
/// one byte still gives one record. The setting is the default unless
/// set.
#[test]
fn a_read_asks_for_the_request_bytes_set() {
    assert_eq!(crate::cluster::request_bytes(&configured(&[])), DEFAULT_REQUEST_BYTES);
    assert_eq!(crate::cluster::request_bytes(&configured(&[(REQUEST_BYTES, "250")])), 250);
    let scratch = Scratch::new("request_bytes");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let nodes = addresses(&node_ports(3));
    let running: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &nodes))).collect();
    let wait = (Duration::from_secs(10), Duration::from_millis(20));
    let client = LogClient::new(1, &nodes, None, wait);
    assert!(eventually(|| client.create().unwrap_or(false)), "the group is made");
    let epoch = client.claim(7, ("c1:7400", "")).unwrap();
    let records: Vec<Vec<u8>> = (0_u8..10).map(|n| vec![n; 100]).collect();
    let (view, positions) = client.append((epoch, 7), &records).unwrap();
    client.sync(*positions.last().unwrap(), view).unwrap();
    let read = |bytes: u32| LogClient::new(1, &nodes, None, wait).asking(bytes).read_next(Lsn(positions[0].0)).unwrap().1.len();
    assert_eq!(read(250), 3);
    assert_eq!(read(DEFAULT_REQUEST_BYTES), 10);
    assert_eq!(read(1), 1, "one record however few bytes are asked");
    for (node, _) in &running {
        node.stop();
    }
}

/// Verifies: [EXTENSION] RULES.md D3922. CLUSTER.REQUEST_BYTES is refused
/// at zero and past a gibibyte, SQLCODE -910, and left as it was.
#[test]
fn the_request_bytes_are_refused_out_of_their_range() {
    let db = configured(&[]);
    for wrong in [0_i128, (1_i128 << 30_u32) + 1] {
        let refused = db.set_setting(REQUEST_BYTES, &Value::Exact(Decimal::new(wrong, 0))).unwrap_err();
        assert_eq!(refused.sqlcode(), -910_i32, "{refused}");
    }
    assert_eq!(crate::cluster::request_bytes(&db), DEFAULT_REQUEST_BYTES);
}

/// Verifies: [EXTENSION] RULES.md D3923. The waits a cluster's nodes
/// derive from CLUSTER.LOG_WAIT_MS follow it. A compute node waits that
/// long for most log nodes, and at each step of its start. A page node
/// waits that long for a parent's replay before a copy, and a copy is
/// awaited twice as long, one wait for the replay and one for making it.
/// A log node holds a sync half as long. A longer wait set lengthens each.
#[test]
fn the_waits_follow_the_log_wait_set() {
    let dir = std::path::Path::new("/turborel");
    for millis in [250_u64, 4000] {
        let set = millis.to_string();
        let db = configured(&[
            (LOG_WAIT_MS, set.as_str()),
            (RANGES, "1"),
            (LOG_NODES, "1=127.0.0.1:7401"),
            (NODE, "1"),
            (PAGE_NODES, "127.0.0.1:7402"),
            (LISTEN, "127.0.0.1:7402"),
        ]);
        let wait = Duration::from_millis(millis);
        let compute = crate::cluster::compute_config(&db, 1).unwrap();
        assert_eq!((compute.log_wait, compute.patience), (wait, wait), "{millis}");
        assert_eq!(crate::cluster::pages_config(&db).unwrap().log_wait, wait, "{millis}");
        assert_eq!(crate::cluster::log_config(&db, dir).unwrap().hold, wait.checked_div(2).unwrap(), "{millis}");
        let asking = Asking::new("127.0.0.1:7402".into(), None, compute.log_wait);
        assert_eq!(asking.patience(COPY_WAITS), wait.saturating_mul(2), "{millis}");
    }
}

/// The bytes `db`'s budget holds for store caches, each reservation's.
fn caches(db: &turborel::db::Database) -> Vec<usize> {
    let budget = db.memory_budget().unwrap();
    budget.reservations().into_iter().filter(|(what, _)| what == "the store's cache").map(|(_, bytes)| bytes).collect()
}

/// `n` bytes as a setting's value.
fn bytes(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// Verifies: [EXTENSION] RULES.md D3920. A page node's ranges' store
/// caches share its STORAGE.CACHE_BYTES evenly, each reserved of its
/// memory budget, and take a new value within a tick of its change. A
/// compute node's cache is its STORAGE.CACHE_BYTES, reserved of its own
/// budget. Regression test (R-TEST-7). Each range's cache and a compute
/// node's took 64 MiB that no budget counted.
#[test]
fn store_caches_share_the_nodes_cache_bytes_in_its_budget() {
    let scratch = Scratch::new("cache_bytes");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, page_db) = page_node(&scratch, runtime.handle(), &listen, &log_nodes);
    page_db.set_setting("STORAGE.CACHE_BYTES", &bytes(1 << 20)).unwrap();
    assert!(eventually(|| caches(&page_db) == [512_usize << 10_u32, 512_usize << 10_u32]), "half each: {:?}", caches(&page_db));
    page_db.set_setting("STORAGE.CACHE_BYTES", &bytes(4 << 20)).unwrap();
    assert!(eventually(|| caches(&page_db) == [2_usize << 20_u32, 2_usize << 20_u32]), "the change taken: {:?}", caches(&page_db));

    let compute_db = configured(&[(REPLICATION_TLS, "OFF")]);
    compute_db.set_setting("STORAGE.CACHE_BYTES", &bytes(3 << 20)).unwrap();
    let config = ComputeConfig { cache_bytes: crate::cluster::cache_bytes(&compute_db), ..compute_config(1, &log_nodes, &listen) };
    let compute = ComputeNode::start(&compute_db, &config).unwrap();
    assert_eq!(caches(&compute_db), [3_usize << 20_u32]);
    compute.stop();
    drop(compute_db.close());
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}
