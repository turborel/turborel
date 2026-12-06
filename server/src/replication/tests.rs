//! Unit tests of a node's settings (RULES.md R-TEST-1), the members named,
//! a node refused before it opens, and the waits derived from its view
//! timeout (RULES.md D3923).

use std::time::{Duration, Instant};

use turborel::db::Database;
use turborel::error::Code;
use turborel::value::{Decimal, Value};
use turborel_replication::{ReplicaId, Transport, VrOptions};

use super::net::{host_and_port, members_of, within};
use super::prepare;
use super::{grouped, parts, wholes};
use crate::settings::{self, MEMBERS, REPLICA, REPLICATION_CA, REPLICATION_TLS, TLS_CERTIFICATE, TLS_KEY};

/// `s` as a value, a whole number if it is one and otherwise text.
fn value(s: &str) -> Value {
    s.parse::<i128>().map_or_else(|_| Value::Char(s.into()), |n| Value::Exact(Decimal::new(n, 0)))
}

/// A database with the replica's and the server's settings declared, and
/// `given` set.
fn configured(given: &[(&str, &str)]) -> Database {
    let db = Database::new();
    settings::declare_replication(&db).unwrap();
    settings::declare(&db).unwrap();
    for (name, text) in given {
        db.set_setting(name, &value(text)).unwrap();
    }
    db
}

/// Verifies: [EXTENSION] RULES.md D57. REPLICATION.MEMBERS names each
/// member by its number and host:port, separated by commas, with spaces
/// around them ignored, in the order of the numbers. An entry without `=`,
/// a number 0, a number named twice, or an address without a port is
/// refused (SQLCODE -910). None named is no member.
#[test]
fn members_are_named_by_number_and_address() {
    let members = members_of(" 2 = db2.example.com:7423, 1=localhost:7423 ,3=[::1]:7423").unwrap();
    let listed: Vec<(u32, &str)> = members.iter().map(|(id, address)| (id.0, address.as_str())).collect();
    assert_eq!(listed, [(1, "localhost:7423"), (2, "db2.example.com:7423"), (3, "[::1]:7423")]);
    assert_eq!(host_and_port("[::1]:7423").unwrap(), ("[::1]".to_owned(), 7423));
    assert!(members_of("").unwrap().is_empty());
    for wrong in ["1", "0=localhost:1", "1=localhost", "1=localhost:x", "1=a:1,1=b:1", "x=a:1"] {
        assert_eq!(members_of(wrong).unwrap_err().code, Code::Api, "{wrong}");
    }
    assert_eq!(members.get(&ReplicaId(1)).map(String::as_str), Some("localhost:7423"));
}

/// Verifies: [EXTENSION] RULES.md D57. A database whose
/// REPLICATION.REPLICA is 0 is not replicated, and prepared as nothing. One
/// whose number is no member, whose members are malformed, or whose TLS is
/// ON without its files named, is refused (SQLCODE -910) before it opens.
/// TLS files named but missing are refused with -915. With TLS OFF, it is
/// prepared, its log storage the group's.
#[test]
fn a_node_is_refused_before_it_opens_if_its_settings_are_wrong() {
    assert!(prepare(&configured(&[]), std::path::Path::new("/db"), false).unwrap().is_none(), "not replicated");
    let members = "1=localhost:7431,2=localhost:7432";
    let refused = |given: &[(&str, &str)]| prepare(&configured(given), std::path::Path::new("/db"), false).err().map(|e| e.code);
    assert_eq!(refused(&[(REPLICA, "3"), (MEMBERS, members), (REPLICATION_TLS, "OFF")]), Some(Code::Api), "no member");
    assert_eq!(refused(&[(REPLICA, "1"), (MEMBERS, "1=localhost"), (REPLICATION_TLS, "OFF")]), Some(Code::Api), "malformed");
    assert_eq!(refused(&[(REPLICA, "1"), (MEMBERS, members)]), Some(Code::Api), "TLS ON, no files");
    let files = [
        (REPLICA, "1"),
        (MEMBERS, members),
        (TLS_CERTIFICATE, "/no/such/chain.pem"),
        (TLS_KEY, "/no/such/key.pem"),
        (REPLICATION_CA, "/no/such/ca.pem"),
    ];
    assert_eq!(refused(&files), Some(Code::Io), "TLS ON, files missing");
    let db = configured(&[(REPLICA, "2"), (MEMBERS, members), (REPLICATION_TLS, "OFF")]);
    let prepared = prepare(&db, std::path::Path::new("/db"), true).unwrap().unwrap();
    assert_eq!(prepared.transport.listen(), "localhost:7432");
    assert_eq!(Transport::members(&*prepared.transport), [ReplicaId(1), ReplicaId(2)]);
}

/// Verifies: [EXTENSION] RULES.md D57. An attempt to connect is given up
/// when its time is out, however long the system would go on, so a link
/// down is made again within a view timeout. A connection made or refused
/// in time is told as it is. Without the limit, Windows's retries of a
/// connection to a port not yet listening outlasted a view timeout, and a
/// healthy primary was given up.
#[test]
fn an_attempt_to_connect_is_given_up_when_its_time_is_out() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let attempt = std::time::Duration::from_millis(1);
    let never = std::future::pending::<std::io::Result<()>>();
    let late = runtime.block_on(within(attempt, "a:1", never)).unwrap_err();
    assert!(late.contains("a:1: no answer within"), "{late}");
    assert_eq!(runtime.block_on(within(attempt, "a:1", async { Ok(1_u8) })), Ok(1_u8));
    let refused = std::io::Error::other("refused");
    assert_eq!(runtime.block_on(within::<u8>(attempt, "a:1", async { Err(refused) })), Err("a:1: refused".to_owned()));
}

/// Verifies: [DESIGN] RULES.md D3923. The waits a replica's server
/// derives from its view timeout follow it and the tick. A node made a
/// group of one is given two view timeouts to serve. The asks for an
/// index's whole run wait first a view timeout, the time a silent link
/// takes to be lost, then twice, four and eight times as long, and no
/// longer. A longer tick, or a view timeout of more ticks, lengthens each
/// as much.
#[test]
fn the_waits_follow_the_view_timeout() {
    let ticks = VrOptions::default().view_timeout_ticks;
    let a = Some(ReplicaId(1));
    for tick in [Duration::from_millis(10), Duration::from_millis(50)] {
        let view_timeout = tick.saturating_mul(u32::try_from(ticks).unwrap());
        assert_eq!(grouped::serve_within(tick, ticks), view_timeout.saturating_mul(2), "{tick:?}");
        assert_eq!(grouped::serve_within(tick, ticks.saturating_mul(3)), view_timeout.saturating_mul(6), "{tick:?}");
        let first = parts::Timing::of(tick).lost();
        assert_eq!(first, view_timeout, "{tick:?}");
        let mut asks = wholes::Asks::new(first);
        let mut at = Instant::now();
        assert!(asks.due(at, a, true), "the first ask");
        for times in [1_u32, 2, 4, 8, 8, 8] {
            let next = at.checked_add(first.saturating_mul(times)).unwrap();
            assert!(!asks.due(next.checked_sub(Duration::from_nanos(1)).unwrap(), a, true), "{tick:?}, {times} not over");
            assert!(asks.due(next, a, true), "{tick:?}, {times} over");
            at = next;
        }
    }
}
