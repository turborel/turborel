//! The range a session naming no range and no database enters on a
//! compute node (RULES.md D4260, D4261). A node of one range serves it
//! there, a node of several the range CLUSTER.DEFAULT_RANGE names, and a
//! node of several and no default refuses it with SQLSTATE 08T05 naming
//! the ranges. The node's own database is entered by naming NODE.

use std::net::TcpStream;

use turborel::error::Code;
use turborel::value::{Decimal, Value};
use turborel_client::connection::{Connection, Trust};
use turborel_client::told::Offer;

use super::super::ranged::RangesNode;
use super::node_ports;
use super::ranged::{Cluster, connected, ran, served, trusting};
use crate::settings::cluster::DEFAULT_RANGE;

/// Makes in range `range` of `node` the table T_ and its number, owned by
/// APP.
fn table_of(node: &RangesNode, range: u64) {
    let db = node.database(range).unwrap();
    db.schema(&format!("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T_{range} (N INTEGER NOT NULL PRIMARY KEY)")).unwrap();
}

/// The range whose table a connection of `offer` to `at` reads, none if
/// it reads neither T_1 nor T_2.
fn entered(at: &str, offer: Offer) -> Option<u64> {
    let mut c = connected(at, offer).unwrap();
    [1, 2].into_iter().find(|range| ran(&mut c, &format!("SELECT N FROM T_{range}")).is_none())
}

/// The refusal of a connection of `offer` to `at`, its SQLSTATE and
/// message.
fn refused(at: &str, offer: Offer) -> (String, String) {
    let stream = TcpStream::connect(at).unwrap();
    let failure = Connection::open_offering(stream, ("APP", &mut Trust), offer).err().unwrap();
    (failure.sqlstate, failure.message)
}

/// Verifies: [EXTENSION] RULES.md D4260, D4261, D3619, D1550. A compute
/// node of range 1 alone has it as its default. A client naming no range
/// and no database enters range 1 and reads its table, and so does one of
/// an earlier release, which asks for no capability, as the range keeps
/// no bounds. One naming the database NODE, in any case, enters the
/// node's own database, which holds no table of the range. Regression test
/// (R-TEST-7). Such a client entered the node's own database, where the
/// range's users are none.
#[test]
fn a_node_of_one_range_serves_a_client_naming_nothing_in_it() {
    let cluster = Cluster::new("ranged_default_one");
    let port = node_ports(1)[0];
    let home = cluster.home("1", port);
    let node = RangesNode::start(&home, trusting(), cluster.runtime.handle()).unwrap();
    let (server, at) = served(&home, &node, port);
    table_of(&node, 1);
    assert_eq!(entered(&at, Offer::default()), Some(1), "naming nothing enters range 1");
    assert_eq!(entered(&at, Offer::none()), Some(1), "a client of an earlier release too");
    assert_eq!(entered(&at, Offer::default().database("node")), None, "NODE is the node's own database");
    server.stop();
    node.stop();
    cluster.stop();
}

/// Verifies: [EXTENSION] RULES.md D4260, D4261, D4124. A compute node of
/// ranges 1 and 2 and no default refuses a client naming nothing with
/// SQLSTATE 08T05, its message naming both ranges, and serves one naming
/// a range or NODE. CLUSTER.DEFAULT_RANGE set to 2 while it runs has such
/// a client enter range 2, and set to 1 range 1. Set to 3, a range the
/// node does not serve, the client is refused with SQLSTATE 08004, which
/// it may try again. A node started with it naming a range CLUSTER.RANGES
/// does not is refused, SQLCODE -910, and one naming a range it does is
/// not.
#[test]
fn a_node_of_several_ranges_serves_a_client_naming_nothing_in_its_default() {
    let cluster = Cluster::new("ranged_default_several");
    let port = node_ports(1)[0];
    let home = cluster.home("1,2", port);
    let node = RangesNode::start(&home, trusting(), cluster.runtime.handle()).unwrap();
    let (server, at) = served(&home, &node, port);
    table_of(&node, 1);
    table_of(&node, 2);
    let (state, message) = refused(&at, Offer::default());
    assert_eq!(state, "08T05", "{message}");
    assert!(message.contains("ranges 1, 2"), "{message}");
    assert_eq!(entered(&at, Offer::default().range(2)), Some(2), "a client naming range 2");
    assert_eq!(entered(&at, Offer::default().database("NODE")), None, "the node's own database");
    for range in [2, 1] {
        home.set_setting(DEFAULT_RANGE, &Value::Exact(Decimal::new(i128::from(range), 0))).unwrap();
        assert_eq!(entered(&at, Offer::default()), Some(range), "the default range {range}");
    }
    home.set_setting(DEFAULT_RANGE, &Value::Exact(Decimal::new(3, 0))).unwrap();
    let (state, message) = refused(&at, Offer::default());
    assert_eq!(state, "08004", "a default not served: {message}");
    assert!(message.contains("default range 3"), "{message}");
    let started = crate::cluster::start(&home, std::path::Path::new(""), cluster.runtime.handle()).err().unwrap();
    assert_eq!(started.code, Code::Api, "{started}");
    assert!(started.msg.contains("DEFAULT_RANGE names range 3"), "{started}");
    assert!(super::super::ranged::default_fits(&home, &[1, 2, 3]).is_ok(), "a default the node serves");
    server.stop();
    node.stop();
    cluster.stop();
}
