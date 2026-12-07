//! A copy of a range made a range of its own on a CLOSED cluster, asked by
//! a compute node whose certificate binds the range it writes alone
//! (RULES.md D4080), and a copy that loses its range to another leaving
//! the other's as it is (RULES.md D4081).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use turborel::backup::DirectoryTarget;
use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::value::Value;
use turborel_replication::service::{Answer, CopyPoint, Refusal, Request};
use turborel_replication::{Lsn, ReplicaId};
use turborel_test_support::Scratch;
use turborel_test_support::database::rows;
use turborel_test_support::tls::{Pki, pki};

use super::super::client::LogClient;
use super::super::compute::ComputeNode;
use super::super::pages::{PageNode, PagesConfig, copy_cut, seed_held};
use super::super::stores::RangeStores;
use super::closed::closed_logs;
use super::nodes::{TICK, compute_config};
use super::roled::{answer, presenting};
use super::{eventually, listening_at, node_ports};
use crate::replication::client_tls;
use crate::settings::cluster::{CLOSED, DROP_RANGES, RANGES};

/// A page node's certificate, naming no range, as a page node's need not.
pub(super) const PAGES: [&str; 1] = ["turborel:role:pages"];

/// A compute node's certificate of range `range` alone.
pub(super) fn compute_of(range: u64) -> Vec<String> {
    vec!["turborel:role:compute".to_owned(), format!("turborel:range:{range}")]
}

/// `uris` as the slices a certificate is made of.
pub(super) fn names(uris: &[String]) -> Vec<&str> {
    uris.iter().map(String::as_str).collect()
}

/// A page node keeping range 1 at `listen` over `nodes`, CLOSED, its
/// certificate of role pages, its CLUSTER.RANGES and CLUSTER.DROP_RANGES
/// `named`. Settings naming as it keeps, and no drop, are not taken
/// again until they change.
fn page_node(
    scratch: &Scratch,
    runtime: &tokio::runtime::Handle,
    authority: &Pki,
    (listen, nodes): (&str, &BTreeMap<ReplicaId, String>),
    (ranges, dropped): (&str, &str),
) -> PageNode {
    let page_db = presenting(authority, "pages", &PAGES, CLOSED);
    for (name, value) in [(RANGES, ranges), (DROP_RANGES, dropped)] {
        page_db.set_setting(name, &Value::Char(value.into())).unwrap();
    }
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    page_db.open_files(&fs, std::path::Path::new("/pages"), &OpenOptions::default()).unwrap();
    let store = Arc::new(RangeStores::new(Arc::new(DirectoryTarget::new("store", &scratch.path("store")).unwrap()), "store"));
    let config = PagesConfig {
        listen: listen.to_owned(),
        ranges: vec![1],
        log_nodes: nodes.clone(),
        tick: TICK,
        log_wait: Duration::from_secs(10),
        keep_seconds: 3600,
        cache_bytes: 16 << 20,
        request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        seed: None,
        records: None,
    };
    PageNode::start(&page_db, runtime, store, config).unwrap()
}

/// A compute node writing `range` over `nodes` and the page node at
/// `listen`, CLOSED, its certificate of role compute bound to `range`
/// alone, and its database, owned by OWNER.
pub(super) fn writer(authority: &Pki, range: u64, (listen, nodes): (&str, &BTreeMap<ReplicaId, String>)) -> (ComputeNode, Database) {
    let db = presenting(authority, &format!("compute{range}"), &names(&compute_of(range)), CLOSED);
    let node = ComputeNode::start(&db, &compute_config(range, nodes, listen)).unwrap();
    if db.create_user("OWNER", b"x").is_ok() {
        db.set_owner("OWNER").unwrap();
    }
    (node, db)
}

/// What OWNER's `sql` on `db` does.
pub(super) fn as_owner(db: &Database, sql: &str) -> turborel::error::Result<()> {
    db.session("OWNER").run(sql).map(|_| ())
}

/// A log client of `range` over `nodes` presenting `authority`'s
/// certificate naming `uris`, CLOSED.
fn client(authority: &Pki, range: u64, nodes: &BTreeMap<ReplicaId, String>, uris: &[&str]) -> LogClient {
    let tls = client_tls(&presenting(authority, "client", uris, CLOSED)).unwrap();
    LogClient::new(range, nodes, tls.as_ref(), (Duration::from_secs(10), Duration::from_millis(20)))
}

/// Whether `answer` is a refusal by role or range saying `why`.
fn unbound(answer: &Answer, why: &str) -> bool {
    matches!(answer, Answer::Refused(Refusal::Unbound(said)) if said.contains(why))
}

/// Verifies: [EXTENSION] RULES.md D4080, D3730, D3760. Three log nodes, a
/// page node and compute nodes, all CLOSED. The writer of range 1, its
/// certificate of role compute bound to range 1 alone, runs CREATE
/// DATABASE COPY 'range3' as of a restore point, and the page node makes
/// range 3, names it in its CLUSTER.RANGES and gives it a group on every
/// log node. A compute node whose certificate binds range 3 writes it and
/// holds the rows before the point. The writer of range 1 gains no right
/// to range 3, whose log its certificate is refused, and a copy as range
/// 3 again, as range 5 that CLUSTER.DROP_RANGES names, and as range 4,
/// whose group the log nodes hold already, are refused. At the page node
/// a COPY of range 1 is refused a compute node's certificate binding
/// range 2 alone and a follower's of range 1. Of two copies as range 73
/// asked at once, the second asked while the first is being made, one
/// makes range 73 and the other is refused.
///
/// Regression test (R-TEST-7). A copy CLOSED needed the asker's
/// certificate to bind the new range too, so each copy restarted the
/// writer with a new certificate.
#[test]
fn closed_a_writer_bound_to_its_range_alone_copies_it_as_a_range() {
    let scratch = Scratch::new("closed_derived");
    let authority = pki("closed-derived");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let listen = listening_at(&format!("localhost:{}", node_ports(1)[0]));
    let pages = page_node(&scratch, runtime.handle(), &authority, (&listen, &nodes), ("1", "5"));
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is opened: {:?}", pages.failure(1));
    let one = writer(&authority, 1, (&listen, &nodes));
    one.1.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = one.1.session("APP");
    s.run("INSERT INTO T VALUES (1), (2)").unwrap();
    s.commit().unwrap();
    one.1.create_restore_point("TWO").unwrap();
    s.run("INSERT INTO T VALUES (3)").unwrap();
    s.commit().unwrap();

    as_owner(&one.1, "CREATE DATABASE COPY 'range3' AS OF RESTORE POINT TWO").unwrap();
    assert!(eventually(|| pages.replayed(3).is_some()), "range 3 is kept: {:?}", pages.failure(3));
    assert!(logs.iter().all(|node| node.groups().contains(&3)), "range 3 has its own group");
    let three = writer(&authority, 3, (&listen, &nodes));
    assert_eq!(rows(&three.1.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);

    let log = nodes.values().next().unwrap();
    let read = answer(&authority, log, &names(&compute_of(1)), &Request::Read { group: 3, from: Lsn(1), most: 1_u32 << 10_u32 });
    assert!(unbound(&read, "other ranges than range 3"), "no right to range 3: {read:?}");
    let made = client(&authority, 4, &nodes, &PAGES);
    assert!(eventually(|| made.create().unwrap_or(false)), "range 4 is made on the log nodes");
    for (copy, why) in [("range3", "kept by this page node already"), ("range5", "CLUSTER.DROP_RANGES"), ("range4", "there already")] {
        let refused = as_owner(&one.1, &format!("CREATE DATABASE COPY '{copy}'")).unwrap_err();
        assert!(refused.msg.contains(why), "{copy}: {refused}");
    }
    let copy = Request::Copy { group: 1, to: 6, point: CopyPoint::End };
    let source = answer(&authority, &listen, &names(&compute_of(2)), &copy);
    assert!(unbound(&source, "other ranges than range 1"), "{source:?}");
    let follower = answer(&authority, &listen, &["turborel:role:follower", "turborel:range:1"], &copy);
    assert!(unbound(&follower, "COPY is asked by a node of role compute alone"), "{follower:?}");

    raced(&pages, &one.1, (&authority, &nodes));
    for (node, db) in [three, one] {
        node.stop();
        drop(db.close());
    }
    pages.stop();
    for node in &logs {
        node.stop();
    }
}

/// Two copies as range 73 asked of `one`'s range at once, the second once
/// the first has made the range's group and while it is held, give one
/// range 73, the other refused.
fn raced(pages: &PageNode, one: &Database, (authority, nodes): (&Pki, &BTreeMap<ReplicaId, String>)) {
    seed_held::hold(73);
    let made = std::thread::scope(|scope| {
        let first = scope.spawn(|| as_owner(one, "CREATE DATABASE COPY 'range73'"));
        let status = client(authority, 73, nodes, &PAGES);
        assert!(eventually(|| status.status().is_ok_and(|s| s.known)), "the first copy makes range 73's group");
        let second = scope.spawn(|| as_owner(one, "CREATE DATABASE COPY 'range73'"));
        std::thread::sleep(Duration::from_millis(200));
        seed_held::release(73);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert_eq!(made.iter().filter(|m| m.is_ok()).count(), 1, "one copy makes range 73: {made:?}");
    let refused = made.iter().find_map(|m| m.as_ref().err()).unwrap();
    assert!(refused.msg.contains("kept by this page node already"), "{refused}");
    assert!(eventually(|| pages.replayed(73).is_some()), "range 73 is kept: {:?}", pages.failure(73));
}

/// Verifies: [EXTENSION] RULES.md D4081, D4080. A copy of range 1 as
/// range 71, another node making range 71 and claiming it once the copy is
/// settled and before the copy makes the group, is refused, and range 71's
/// group stays on every log node under the other's claim, as a copy drops
/// no group whose first claim it did not take. Range 71 is no range of the
/// page node's. A copy as range 72, which the page node's CLUSTER.RANGES
/// names and it has not taken on yet, is refused.
#[test]
fn a_copy_that_loses_its_range_to_another_leaves_the_others() {
    let scratch = Scratch::new("closed_derived_race");
    let authority = Arc::new(pki("closed-derived-race"));
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let (logs, nodes) = closed_logs(&scratch, &runtime, &authority);
    let listen = listening_at(&format!("localhost:{}", node_ports(1)[0]));
    let pages = page_node(&scratch, runtime.handle(), &authority, (&listen, &nodes), ("1,72", ""));
    assert!(eventually(|| pages.replayed(1).is_some()), "range 1 is opened: {:?}", pages.failure(1));
    let one = writer(&authority, 1, (&listen, &nodes));
    one.1.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let named = as_owner(&one.1, "CREATE DATABASE COPY 'range72'").unwrap_err();
    assert!(named.msg.contains("named by CLUSTER.RANGES"), "a range named and not yet taken on: {named}");

    let (other, at) = (Arc::clone(&authority), nodes.clone());
    copy_cut::racing(71, move || {
        let making = client(&other, 71, &at, &PAGES);
        assert!(making.create().unwrap(), "the other node makes range 71");
        client(&other, 71, &at, &names(&compute_of(71))).claim(99, ("compute71:7400", "")).unwrap();
    });
    let refused = as_owner(&one.1, "CREATE DATABASE COPY 'range71'").unwrap_err();
    assert!(refused.msg.contains("made by another copy meanwhile"), "{refused}");
    let status = client(&authority, 71, &nodes, &PAGES).status().unwrap();
    assert!(status.known && status.nonce == 99, "range 71 is the other's still: {status:?}");
    assert!(pages.replayed(71).is_none() && pages.failure(71).is_none(), "range 71 is not the page node's");
    one.0.stop();
    drop(one.1.close());
    pages.stop();
    for node in &logs {
        node.stop();
    }
}
