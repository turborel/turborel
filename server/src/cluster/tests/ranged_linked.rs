//! The range links of a compute node of several ranges (RULES.md D3788,
//! D4120): one hub at its CLUSTER.LISTEN takes the links of each range it
//! writes, found by the range a link asks.

use std::time::Duration;

use turborel::ast::IsolationLevel;
use turborel::catalog::QualifiedName;
use turborel::span::wire::{Change, Message, Open};
use turborel::span::{BranchLink, Ranger};
use turborel::value::types::TypeRegistry;
use turborel::value::{Decimal, Value};
use turborel_test_support::database::rows;

use super::super::client::LogClient;
use super::super::ranged::RangesNode;
use super::nodes::TICK;
use super::ranged::{Cluster, trusting};
use super::{listening_at, node_ports};
use crate::replication::Spanning;
use crate::settings::cluster::LISTEN;

/// The next answer on `branch`, within 30 seconds.
fn answer(branch: &dyn BranchLink) -> Message {
    for _ in 0..300_u32 {
        if let Some(bytes) = branch.recv(Duration::from_millis(100)).unwrap() {
            return Message::decode(&bytes, &TypeRegistry::default()).unwrap();
        }
    }
    panic!("no answer within 30 seconds");
}

/// Opens a branch on `range` through `ranges` as APP, inserts a row into
/// `table` there and commits it, and gives each answer.
fn written(ranges: &Spanning, range: u64, table: &str) -> [Message; 3] {
    let branch = ranges.open(range).unwrap();
    let open = Open { name: b"linked".to_vec(), auth: "APP".into(), role: None, level: IsolationLevel::Serializable, seen: ranges.now() };
    let table = QualifiedName { auth: "APP".into(), ident: table.into() };
    let insert = Message::Write(table, vec![Change::Insert(vec![Value::Exact(Decimal::new(i128::from(range), 0))])]);
    [Message::Open(open), insert, Message::Commit(0)].map(|message| {
        branch.send(message.encode()).unwrap();
        answer(&*branch)
    })
}

/// Verifies: [EXTENSION] RULES.md D3788, D4120, D4127. A compute node
/// writing ranges 1 and 2, its CLUSTER.LISTEN naming an address, claims
/// each with that address as its link address, and gives each range's
/// database its own ranges. A branch opened on range 2 from range 1
/// writes range 2's table M, and one opened on range 1 from range 2 writes
/// range 1's table L, each reaching the same address and served by the
/// range it asks.
#[test]
fn a_node_of_several_ranges_takes_each_ranges_links_at_one_hub() {
    let cluster = Cluster::new("ranged_linked");
    let ports = node_ports(2);
    let home = cluster.home("1,2", ports[0]);
    let link = listening_at(&format!("127.0.0.1:{}", ports[1]));
    home.set_setting(LISTEN, &Value::Char(link.as_str().into())).unwrap();
    let node = RangesNode::start(&home, trusting(), cluster.runtime.handle()).unwrap();
    let (one, two) = (node.database(1).unwrap(), node.database(2).unwrap());
    for (range, db) in [(1, &one), (2, &two)] {
        assert_eq!(db.ranger().map(|r| r.own()), Some(range), "range {range}'s database is given its ranges");
        let client = LogClient::new(range, &cluster.log_nodes, None, (TICK.saturating_mul(100), TICK));
        assert_eq!(client.status().unwrap().link, link, "range {range}'s claim tells the node's link address");
    }
    one.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE L (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    two.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE M (N INTEGER NOT NULL PRIMARY KEY)").unwrap();
    let waits = (TICK.saturating_mul(100), TICK);
    let from_one = Spanning::new(&one, 1, (&cluster.log_nodes, None), waits, cluster.runtime.handle()).unwrap();
    let from_two = Spanning::new(&two, 2, (&cluster.log_nodes, None), waits, cluster.runtime.handle()).unwrap();
    let wrote = |answers: &[Message; 3]| matches!(answers, [Message::Opened, Message::Done(1), Message::Done(0)]);
    let to_two = written(&from_one, 2, "M");
    assert!(wrote(&to_two), "range 2, which alone holds M, answers a link asking it: {to_two:?}");
    let to_one = written(&from_two, 1, "L");
    assert!(wrote(&to_one), "range 1, which alone holds L, answers a link asking it: {to_one:?}");
    assert_eq!(rows(&two.session("APP"), "SELECT N FROM M").unwrap(), ["2"]);
    assert_eq!(rows(&one.session("APP"), "SELECT N FROM L").unwrap(), ["1"]);
    from_one.stop();
    from_two.stop();
    node.stop();
    cluster.stop();
}
