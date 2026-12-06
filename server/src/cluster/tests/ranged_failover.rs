//! A compute node of two ranges, one failed over to a standby while the
//! other keeps serving (RULES.md D4123, D3743). The node's writers are
//! stepped, run by the test, so the writer of range 1 falls silent as a
//! node whose range's watch is held up does, and the standby of range 1
//! takes it.

use std::sync::Arc;

use turborel::db::Database;
use turborel_client::told::Offer;
use turborel_test_support::database::rows;

use super::super::clock::wall;
use super::super::compute::ComputeNode;
use super::super::follower::{FollowConfig, FollowerNode};
use super::super::links::links;
use super::super::ranged::{Opens, RangeNode, RangesNode};
use super::nodes::compute_config;
use super::ranged::{Cluster, connected, ran, served, shown, trusting};
use super::{configured, eventually, node_ports};
use crate::settings::REPLICATION_TLS;

/// What opens each range of `home` as a writer stepped by the test, over
/// the links `home`'s settings name.
fn stepped(home: &Database) -> Opens {
    let home = home.clone();
    Arc::new(move |db: &Database, range: u64| {
        let config = crate::cluster::compute_config(&home, range)?;
        let nodes = links(&home, &config)?;
        ComputeNode::stepped(db, &config, nodes, &wall()).map(RangeNode::Compute)
    })
}

/// Verifies: [EXTENSION] RULES.md D4123, D4122, D4128, D3743, D3107. A
/// compute node writes ranges 1 and 2, and a standby follower of range 1
/// stands by. Range 1's writer falls silent, its watch held, and the
/// standby takes range 1, while a client naming range 2 keeps writing on
/// the node. A write of the node's range 1 then fails, as its claim was
/// fenced, and its watch, run once, finds the later claim and stops it:
/// the node lets range 1 go, kept out while CLUSTER.RANGES names it, a
/// client naming range 1 sent on to the standby (SQLSTATE 08T03), and its
/// own database shows range 1 FENCED and range 2 SERVING. Range 2 writes
/// throughout, and the standby writes range 1.
#[test]
fn one_range_fails_over_to_a_standby_while_the_other_serves() {
    let cluster = Cluster::new("ranged_failover");
    let ports = node_ports(2);
    let home = cluster.home("1,2", ports[0]);
    let node = RangesNode::over(&home, trusting(), stepped(&home)).unwrap();
    node.opened_all().unwrap();
    let (server, at) = served(&home, &node, ports[0]);
    let one = node.database(1).unwrap();
    one.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE L (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    node.database(2).unwrap().schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE M (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let mut two = connected(&at, Offer::default().range(2)).unwrap();
    assert_eq!(ran(&mut two, "INSERT INTO M VALUES (0)"), None);

    let standby_db = configured(&[(REPLICATION_TLS, "OFF")]);
    let standby_at = format!("127.0.0.1:{}", ports[1]);
    let config =
        crate::cluster::compute::ComputeConfig { address: standby_at.clone(), ..compute_config(1, &cluster.log_nodes, &cluster.listen) };
    let follow = FollowConfig { listen: None, standby: true };
    let standby = FollowerNode::start(&standby_db, &config, (&follow, Some(cluster.runtime.handle()))).unwrap();
    let mut n = 1_i64;
    let taken = eventually(|| {
        n += 1_i64;
        assert_eq!(ran(&mut two, &format!("INSERT INTO M VALUES ({n})")), None, "range 2 writes while range 1 fails over");
        standby.epoch().is_some()
    });
    assert!(taken, "the standby takes range 1");

    let_go_once_fenced(&node, &one);
    assert!(
        eventually(|| {
            node.reconcile();
            node.ranges() == [2]
        }),
        "the node lets range 1 go: {:?}",
        node.ranges()
    );
    let sent = connected(&at, Offer::default().range(1)).err();
    assert_eq!(sent, Some(("08T03".to_owned(), Some(standby_at))), "a client naming range 1 is sent to the standby");
    assert_eq!(shown(&home), ["1,FENCED", "2,SERVING"]);
    node.reconcile();
    assert_eq!(node.ranges(), [2], "range 1 is kept out while it is named");
    assert_eq!(ran(&mut connected(&at, Offer::default().range(2)).unwrap(), "INSERT INTO M VALUES (1000)"), None, "range 2 serves on");
    standby_writes(&standby_db);

    server.stop();
    node.stop();
    standby.stop();
    drop(standby_db.close());
    cluster.stop();
}

/// Finds a write of the node's range 1, of `one`, refused, as its claim
/// was fenced, and runs its writer's watch once, which stops it.
fn let_go_once_fenced(node: &RangesNode, one: &Database) {
    let s = one.session("APP");
    let written = s.run("INSERT INTO L VALUES (1)").and_then(|_| s.commit());
    assert!(written.is_err(), "the node's range 1 was fenced");
    drop(s.rollback());
    assert_eq!(node.with_node(1, |range| if let RangeNode::Compute(writer) = range { writer.step() } else { true }), Some(false));
}

/// Finds the standby, of `standby_db`, writing range 1.
fn standby_writes(standby_db: &Database) {
    let wrote = eventually(|| {
        let s = standby_db.session("APP");
        let done = s.run("INSERT INTO L VALUES (7)").and_then(|_| s.commit()).is_ok();
        if !done {
            drop(s.rollback());
        }
        done
    });
    assert!(wrote, "the standby writes range 1");
    assert_eq!(rows(&standby_db.session("APP"), "SELECT N FROM L").unwrap(), ["7"]);
}
