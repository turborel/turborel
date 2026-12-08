//! A connection naming a range, refused by a server of no cluster
//! (RULES.md D3610).

use std::net::TcpStream;

use turborel::db::Database;
use turborel_client::connection::{Connection, Trust};
use turborel_client::told::Offer;
use turborel_test_support::server::start;

/// Verifies: [EXTENSION] RULES.md D3610. A server of no cluster refuses a
/// connection that asks for `range` and names a range, with SQLSTATE
/// 08004, and serves one that names a range without asking for `range`,
/// as a client of an earlier release would.
#[test]
fn a_server_of_no_cluster_refuses_a_connection_naming_a_range() {
    let db = Database::new();
    let running = start(&db, &[]);
    let stream = TcpStream::connect(running.address).unwrap();
    let refused = Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(1)).unwrap_err();
    assert_eq!(refused.sqlstate, "08004", "{refused}");
    let stream = TcpStream::connect(running.address).unwrap();
    let mut served = Connection::open_offering(stream, ("X", &mut Trust), Offer::none().attribute("range", "1")).unwrap();
    served.query("VALUES 1").unwrap();
}
