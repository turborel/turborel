//! A page node keeping range 2 in a store of its own (RULES.md D3762):
//! each range's objects in its own store alone, so the credential of one
//! reads nothing of the other, and a compute node writing the range kept
//! apart as any other. A change of the setting that would move the
//! range placed is refused, told, and the range stays (RULES.md D3763).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use turborel::backup::{BackupTarget, DirectoryTarget};
use turborel::db::{Database, OpenOptions};
use turborel::diagnostics::{Diagnostics, Event};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::disk::store::space_name;
use turborel::error::Code;
use turborel::value::Value;
use turborel_replication::ReplicaId;
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;

use super::super::pages::{PageNode, PagesConfig, range_path};
use super::super::stores;
use super::nodes::compute;
use super::{addresses, configured, eventually, listening_at, log_node, node_ports};
use crate::settings::REPLICATION_TLS;
use crate::settings::cluster::RANGE_STORES;

/// Keeps the messages of the failures told.
struct Failures(Arc<Mutex<Vec<String>>>);

impl Diagnostics for Failures {
    fn event(&self, event: &Event) {
        if let Event::Failed(e) = event {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(e.msg.clone());
        }
    }
}

/// Checks that the store in `two_dir` holds objects of range 2 alone and
/// the store in `one_dir` objects of range 1 and none of range 2, and that
/// neither store reads an object of the other's range (SQLCODE -910).
fn each_store_holds_its_own_alone(one_dir: &std::path::Path, two_dir: &std::path::Path) {
    let (space_one, space_two) = (space_name(&range_path(1)), space_name(&range_path(2)));
    let one_store = DirectoryTarget::new("owner1", one_dir).unwrap();
    let two_store = DirectoryTarget::new("owner2", two_dir).unwrap();
    let in_two = two_store.list("").unwrap();
    assert!(!in_two.is_empty() && in_two.iter().all(|n| n.starts_with(&format!("{space_two}/"))), "{in_two:?}");
    let in_one = one_store.list("").unwrap();
    assert!(in_one.iter().any(|n| n.starts_with(&format!("{space_one}/"))), "{in_one:?}");
    assert!(!in_one.iter().any(|n| n.starts_with(&space_two)), "{in_one:?}");
    let theirs = in_one.iter().find(|n| n.starts_with(&space_one)).unwrap();
    assert_eq!(two_store.read(theirs, 0, 16).unwrap_err().code, Code::Api, "range 2's store reads no object of range 1");
    assert_eq!(one_store.read(&in_two[0], 0, 16).unwrap_err().code, Code::Api, "CLUSTER.STORE reads no object of range 2");
}

/// Starts a page node at `listen` over the log nodes `log_nodes`, keeping
/// ranges 1 and 2, its CLUSTER.STORE `default` and CLUSTER.RANGE_STORES
/// `apart`. It gives the node's database, the node and the messages of the
/// failures it tells.
fn page_node(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    (listen, log_nodes): (&str, &BTreeMap<ReplicaId, String>),
    (default, apart): (&str, &str),
) -> (Database, PageNode, Arc<Mutex<Vec<String>>>) {
    let page_db = configured(&[(REPLICATION_TLS, "OFF"), (RANGE_STORES, apart)]);
    let failures = Arc::new(Mutex::new(Vec::new()));
    page_db.set_diagnostics(Box::new(Failures(Arc::clone(&failures)))).unwrap();
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    page_db.open_files(&fs, std::path::Path::new("/pages"), &OpenOptions::default()).unwrap();
    let store = stores::of(&page_db, &scratch.path("pages"), (default, apart)).unwrap();
    let config = PagesConfig {
        listen: listen.to_owned(),
        ranges: vec![1, 2],
        log_nodes: log_nodes.clone(),
        tick: Duration::from_millis(20),
        log_wait: Duration::from_secs(10),
        keep_seconds: 3600,
        cache_bytes: 16 << 20,
        request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        seed: None,
        seed_record: None,
    };
    let pages = PageNode::start(&page_db, runtime, store, config).unwrap();
    (page_db, pages, failures)
}

/// Verifies: [EXTENSION] RULES.md D3762. A page node keeps ranges 1 and 2,
/// range 2 named in CLUSTER.RANGE_STORES with a directory of its own and
/// range 1 in CLUSTER.STORE's. Both open, and a compute node writes range
/// 2, which the page node follows. Every object of range 2 is in its own
/// store and none in CLUSTER.STORE's, which holds range 1's, so range 2's
/// store, opened as its credential would open it, lists no object of
/// range 1 and reads none (SQLCODE -910), and CLUSTER.STORE's reads none
/// of range 2. Verifies: [EXTENSION] RULES.md D3763. CLUSTER.RANGE_STORES
/// changed as the node runs to keep range 2 in another store is refused,
/// told once in the event log naming the range and both stores. The page
/// node follows range 2 still, and the store named after holds nothing.
#[test]
fn a_range_kept_apart_is_in_its_own_store_alone() {
    let scratch = Scratch::new("ranges_apart");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (one_dir, two_dir) = (scratch.path("owner1"), scratch.path("owner2"));
    let default = format!("dir:{}", one_dir.display());
    let two_location = format!("dir:{}", two_dir.display());
    let apart = format!("2={two_location}");
    let (page_db, pages, failures) = page_node(&scratch, runtime.handle(), (&listen, &log_nodes), (&default, &apart));
    assert!(eventually(|| pages.replayed(1).is_some() && pages.replayed(2).is_some()), "{:?}", (pages.failure(1), pages.failure(2)));
    let (two, two_db) = compute(2, &log_nodes, &listen);
    two_db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = two_db.session("APP");
    s.run("INSERT INTO T VALUES (2)").unwrap();
    s.commit().unwrap();
    let followed = || pages.database(2).is_some_and(|db| rows(&db.session("APP"), "SELECT K FROM T").is_ok_and(|r| r == ["2"]));
    assert!(eventually(followed), "the page node follows range 2");

    each_store_holds_its_own_alone(&one_dir, &two_dir);

    let three_dir = scratch.path("owner3");
    let three_location = format!("dir:{}", three_dir.display());
    page_db.set_setting(RANGE_STORES, &Value::Char(format!("2={three_location}").as_str().into())).unwrap();
    let refusals = || {
        failures.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|m| m.contains("cannot move")).cloned().collect::<Vec<_>>()
    };
    assert!(eventually(|| !refusals().is_empty()), "the change is refused and told");
    s.run("INSERT INTO T VALUES (3)").unwrap();
    s.commit().unwrap();
    let three =
        || pages.database(2).is_some_and(|db| rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").is_ok_and(|r| r == ["2", "3"]));
    assert!(eventually(three), "the page node follows range 2 still");
    let told = refusals();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("range 2") && told[0].contains(&two_location) && told[0].contains(&three_location), "{told:?}");
    assert!(DirectoryTarget::new("owner3", &three_dir).unwrap().list("").unwrap().is_empty(), "nothing moved to the store named after");
    two.stop();
    drop(two_db.close());
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
}
