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
use super::super::follower::FollowerNode;
use super::super::pages::RangeState;
use super::nodes::{TICK, compute, compute_config, page_node_of};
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

/// Verifies: [EXTENSION] RULES.md D3601, D3602, D3603, D3605, D3607. A
/// page node keeping range 1 takes on range 2 while it runs, which is made
/// and opened, showing OPENING until it is KEPT, and a compute node writes
/// it. Let go, it is closed with its log and pages kept, and taken on again
/// it holds every row. Dropped, its group is gone from every log node, and
/// its writer stops, told the range was dropped. A drop asked again is
/// whole already. The page node's settings do the same: CLUSTER.RANGES
/// naming range 3 takes it on, and CLUSTER.DROP_RANGES naming it drops it,
/// while a range named by both is refused and nothing changes. A range
/// taken on by a call is not let go while the settings stay as they were.
#[test]
fn ranges_are_taken_on_let_go_and_dropped_live() {
    let scratch = Scratch::new("ranges_live");
    let runtime = crate::runtime::runtime(Some(2)).unwrap();
    let ports = node_ports(4);
    let log_nodes = addresses(&ports[..3]);
    let logs: Vec<_> = (1..=3).map(|me| log_node(&scratch, &runtime, (me, &log_nodes))).collect();
    let listen = listening_at(&format!("127.0.0.1:{}", ports[3]));
    let (pages, page_db) = page_node_of(&scratch, runtime.handle(), (&listen, &log_nodes), (&[1], None));
    pages.keep(&page_db, 2, None).unwrap();
    assert!(pages.states().contains(&(2, RangeState::Opening)) || pages.replayed(2).is_some());
    assert!(eventually(|| pages.replayed(2).is_some()), "range 2 is opened: {:?}", pages.failure(2));
    assert!(pages.states().contains(&(2, RangeState::Kept)));

    let (two, two_db) = compute(2, &log_nodes, &listen);
    committed(&two_db, true, &[1, 2, 3]);
    assert!(eventually(|| pages.database(2).as_ref().and_then(count).as_deref() == Some("3")), "the page node follows range 2");
    pages.let_go(2);
    assert_eq!(pages.replayed(2), None);
    assert!(logs.iter().all(|(node, _)| node.groups().contains(&2)), "its log is kept");
    pages.keep(&page_db, 2, None).unwrap();
    assert!(eventually(|| pages.database(2).as_ref().and_then(count).as_deref() == Some("3")), "taken on again, it holds every row");

    let told = stops(&two_db);
    assert!(pages.drop_range(2).unwrap(), "dropped whole");
    assert!(logs.iter().all(|(node, _)| !node.groups().contains(&2)), "its group is gone");
    assert!(pages.drop_range(2).unwrap(), "asked again");
    let client = LogClient::new(2, &log_nodes, None, (TICK.saturating_mul(100), TICK));
    assert!(client.held_by_none());
    assert!(
        eventually(|| told.lock().unwrap().iter().any(|why| why.contains("range 2 was dropped"))),
        "its writer stops: {:?}",
        told.lock().unwrap()
    );
    two.stop();
    drop(two_db.close());

    page_db.set_setting(RANGES, &Value::Char("1,3".into())).unwrap();
    assert!(eventually(|| pages.replayed(3).is_some()), "range 3 is taken on: {:?}", pages.failure(3));
    page_db.set_setting(DROP_RANGES, &Value::Char("3".into())).unwrap();
    assert_eq!(pages.reconcile(&page_db).unwrap_err().code, turborel::error::Code::Api, "named by both");
    assert!(pages.replayed(3).is_some(), "nothing changed");
    page_db.set_setting(RANGES, &Value::Char("1".into())).unwrap();
    assert!(eventually(|| logs.iter().all(|(node, _)| !node.groups().contains(&3))), "range 3 is dropped");
    assert_eq!(pages.states(), [(1, RangeState::Kept)]);
    pages.stop();
    for (node, _) in &logs {
        node.stop();
    }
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
    let follower = FollowerNode::start(&follower_db, &compute_config(1, &log_nodes, &listen)).unwrap();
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
