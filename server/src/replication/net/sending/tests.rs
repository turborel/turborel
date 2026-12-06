// Unit tests of the bytes a transport's links and inbox hold (RULES.md
// R-TEST-1, D3921).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use turborel::db::Database;
use turborel::value::{Decimal, Value};
use turborel_replication::ReplicaId;
use turborel_replication::capabilities::tags;
use turborel_replication::driver::Inbox;

use super::super::TcpTransport;
use crate::replication::{Links, link_bytes};
use crate::settings::{self, LINK_BYTES, TICK_MS};

/// A database the replica's settings are declared on, `given` set.
fn configured(given: &[(&str, i128)]) -> Database {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    for (name, n) in given {
        db.set_setting(name, &Value::Exact(Decimal::new(*n, 0))).unwrap();
    }
    db
}

/// A COMMIT frame `len` bytes long.
fn commit(len: usize) -> Vec<u8> {
    let mut frame = vec![0_u8; len];
    frame[0] = tags::COMMIT;
    frame
}

/// Verifies: [EXTENSION] RULES.md D3921. REPLICATION.LINK_BYTES zero
/// derives a link's bytes from REPLICATION.TICK_MS, what a gigabit link
/// carries between two heartbeats, and a value set is taken as it is. A
/// transport bounded by it holds that many bytes of each link's frames,
/// and its inbox that many for each other member: two members past it
/// replace the older COMMIT, and not before.
#[test]
fn the_link_bytes_set_bound_each_link_and_the_inbox() {
    assert_eq!(link_bytes(&configured(&[])), 25_000_000);
    assert_eq!(link_bytes(&configured(&[(TICK_MS, 50)])), 12_500_000, "half the tick, half the bytes");
    let db = configured(&[(LINK_BYTES, 1000)]);
    assert_eq!(link_bytes(&db), 1000);
    let members: BTreeMap<ReplicaId, String> = (1..=3).map(|n| (ReplicaId(n), format!("127.0.0.1:{n}"))).collect();
    let (inbox, links) = (Arc::new(Inbox::default()), Arc::new(Links::new(ReplicaId(1), &members)));
    let transport = TcpTransport::new(
        (ReplicaId(1), members),
        ("127.0.0.1:0".to_owned(), Duration::from_millis(100)),
        None,
        (Arc::clone(&inbox), links),
    )
    .unwrap();
    transport.bound_links(&db);
    assert_eq!(transport.sends.bound(), 1000);
    for _ in 0_u8..3 {
        inbox.push(ReplicaId(2), commit(600));
    }
    assert_eq!(inbox.bytes(), 1800, "within two members' 1000 bytes each");
    inbox.push(ReplicaId(2), commit(600));
    assert_eq!(inbox.bytes(), 600, "past them the newer COMMIT replaces the older");
}

/// Verifies: [EXTENSION] RULES.md D3921. REPLICATION.LINK_BYTES is
/// refused below zero and past a gibibyte, SQLCODE -103, and left as it
/// was.
#[test]
fn the_link_bytes_are_refused_out_of_their_range() {
    let db = configured(&[]);
    for wrong in [-1_i128, (1_i128 << 30_u32) + 1] {
        let refused = db.set_setting(LINK_BYTES, &Value::Exact(Decimal::new(wrong, 0))).unwrap_err();
        assert_eq!(refused.sqlcode(), -910_i32, "{refused}");
    }
    assert_eq!(settings::count(&db, LINK_BYTES), 0);
}
