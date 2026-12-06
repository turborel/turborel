//! A follower of two ranges taking their parts at one hub of the node's
//! (RULES.md D4127): each range's writer spreads its queries over it, the
//! hub reading each part in the database of its range.

use turborel::value::Value;
use turborel_test_support::database::rows;

use super::super::ranged::RangesNode;
use super::nodes::compute;
use super::ranged::{Cluster, trusting};
use super::standby::{QUERY, reader, shown as explained};
use super::{eventually, listening_at, node_ports};
use crate::settings::cluster::{LISTEN, ROLE};

/// Verifies: [EXTENSION] RULES.md D4127, D4120, D3740, D3741. The writers
/// of ranges 1 and 2 each hold a table R of rows of its own range, and a
/// follower of both takes parts at one hub. Each writer's query, spread
/// over up to 2 members, shows that a member gave morsels, and its rows
/// are those it reads alone, so the hub read each range's part in that
/// range's database.
#[test]
fn a_follower_of_two_ranges_takes_each_ranges_parts_at_one_hub() {
    let cluster = Cluster::new("ranged_followed");
    let writers = [1_u64, 2_u64].map(|range| {
        let (writer, db) = compute(range, &cluster.log_nodes, &cluster.listen);
        writer.spread(cluster.runtime.handle()).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE R (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER)").unwrap();
        let s = db.session("APP");
        let width = i64::try_from(range).unwrap() * 3;
        let values: Vec<String> = (0_i64..2_000_i64).map(|k| format!("({k}, {}, {})", k % width, (k * 37_i64) % 3_000_i64)).collect();
        s.run(&format!("INSERT INTO R VALUES {}", values.join(", "))).unwrap();
        s.commit().unwrap();
        (writer, db)
    });
    let ports = node_ports(2);
    let home = cluster.home("1,2", ports[0]);
    home.set_setting(ROLE, &Value::Char("FOLLOWER".into())).unwrap();
    home.set_setting(LISTEN, &Value::Char(listening_at(&format!("127.0.0.1:{}", ports[1])).into())).unwrap();
    let node = RangesNode::start(&home, trusting(), cluster.runtime.handle()).unwrap();
    assert_eq!(node.ranges(), [1, 2]);
    for (_, db) in &writers {
        let alone = rows(&reader(db, 0), QUERY).unwrap();
        let spread = reader(db, 2);
        let gave = || explained(&spread, &format!("EXPLAIN ANALYZE {QUERY}")).contains("morsels on members=");
        assert!(eventually(gave), "the follower gave morsels: {}", explained(&spread, &format!("EXPLAIN ANALYZE {QUERY}")));
        assert_eq!(rows(&spread, QUERY).unwrap(), alone, "the same rows spread");
    }
    node.stop();
    for (writer, db) in writers {
        writer.stop();
        drop(db.close());
    }
    cluster.stop();
}
