//! A replica group whose links are slower than its ticks (RULES.md D4060,
//! D4061). Each member is named by a relay that holds every byte for a
//! while both ways, so each link's round trip is twice that. A link whose
//! handshake outlasts the three ticks a step had is still made, each step
//! given the time the round trips measured allow, so a group whose round
//! trip fits its lease serves, slowly. Each node tells its links slow, and
//! REPLICAS shows each member's round trip. A group whose round trip
//! outlasts its lease serves nothing, and a primary's refusal names its
//! slow links as the cause.

use std::net::SocketAddr;
use std::time::Duration;

use turborel::error::{Code, SqlState};
use turborel::value::{Decimal, Value};
use turborel_server::settings::{LISTEN, TICK_MS};
use turborel_test_support::database::rows;
use turborel_test_support::relay::Relay;

use crate::common::{Pki, Scratch, pki};
use crate::replication::{Node, eventually, on_primary, ports, release, start_with_values};

/// The milliseconds of a tick of these groups. Three of them, 300 ms, is
/// the least a step of making a link has.
const TICK: u64 = 100;

/// The milliseconds a relay holds each byte one way, so a round trip of
/// 360 ms. It outlasts the three ticks a step had, and fits the lease of
/// five ticks, 500 ms.
const SLOW: u64 = 180;

/// The milliseconds a relay holds each byte one way, so a round trip of
/// 600 ms, which outlasts the lease.
const SLOWER: u64 = 300;

/// Three members, each named by a relay that holds each byte for `delay`
/// both ways, secured by `pki`, ticking every `TICK`.
fn slow_group(scratch: &Scratch, pki: &Pki, runtime: &tokio::runtime::Runtime, delay: u64) -> (Vec<Relay>, Vec<Node>) {
    let listening = ports(3);
    let relays: Vec<Relay> = listening.iter().map(|&p| Relay::new(SocketAddr::from(([127, 0, 0, 1], p)))).collect();
    for relay in &relays {
        relay.delay(Duration::from_millis(delay));
    }
    let named: Vec<u16> = relays.iter().map(Relay::port).collect();
    let tick = Value::Exact(Decimal::new(i128::from(TICK), 0));
    let nodes = (1..=3_u32)
        .zip(&listening)
        .map(|(me, &port)| {
            let listen = Value::Char(format!("127.0.0.1:{port}").into());
            release(port);
            start_with_values(scratch, (me, &named), (Some(pki), runtime), (true, &[(LISTEN, listen), (TICK_MS, tick.clone())]))
        })
        .collect();
    (relays, nodes)
}

/// Whether `node` told a link of its slow for ticks of `TICK`, by
/// `measured`.
fn told_slow(node: &Node, measured: &str) -> bool {
    let tick = format!("tick_ms: {TICK}");
    node.kept.all().iter().any(|e| e.contains("SlowLink") && e.contains(&format!("measured: \"{measured}\"")) && e.contains(&tick))
}

/// Verifies: [DESIGN] RULES.md D4060, D4061. Three members whose links
/// each take a round trip of 360 ms, past the three ticks of 100 ms a step
/// of making a link had, and within the lease of five. Each link is made
/// all the same, a step that ran out doubling the next, and the group
/// commits. Each node tells a link slow by its round trip, naming the
/// member, the time and REPLICATION.TICK_MS, and REPLICAS shows each other
/// member's round trip, at least the 360 ms the relays add. Regression
/// test (R-TEST-7). A link's handshake was given three ticks, so a group
/// whose round trips outlasted them never made a link and took no
/// transaction.
#[test]
fn a_group_whose_round_trips_outlast_its_ticks_serves() {
    let scratch = Scratch::new("slow-links-serve");
    let pki = pki("slow-links-serve-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let (_relays, nodes) = slow_group(&scratch, &pki, &runtime, SLOW);
    let primary = on_primary(&nodes, |db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            db.create_user("OWNER", b"x").map_err(|e| e.code)?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER)").map(drop).map_err(|e| e.code)
    });
    assert!(
        eventually(|| nodes.iter().all(|n| told_slow(n, "round trip"))),
        "{:?}",
        nodes.iter().map(|n| n.kept.all()).collect::<Vec<_>>()
    );
    let shown = "SELECT ROUND_TRIP_MS FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'NO'";
    let round_trips = || rows(&primary.db.session("OWNER"), shown).unwrap_or_default();
    assert!(
        eventually(|| round_trips().iter().filter(|r| r.parse::<u64>().is_ok_and(|ms| ms >= SLOW * 2)).count() == 2),
        "{:?}",
        round_trips()
    );
    let own = "SELECT ROUND_TRIP_MS FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'YES'";
    assert_eq!(rows(&primary.db.session("OWNER"), own), Ok(vec!["NULL".to_owned()]), "none of this node");
    for node in nodes {
        node.stop();
    }
}

/// Verifies: [DESIGN] RULES.md D1417, D4061. Three members whose links
/// each take a round trip of 600 ms, past the lease of five ticks of
/// 100 ms, so no quorum ever confirms a primary's view. Each node tells a
/// link slow, naming the member, the time and REPLICATION.TICK_MS. A
/// statement on a member serving as primary is refused as a connection
/// lost, SQLSTATE 08006, and the refusal names the cause, links slower
/// than REPLICATION.TICK_MS allows. Regression test (R-TEST-7). Such a
/// group refused every statement for the lease alone, and nothing told
/// the operator why.
#[test]
fn a_refusal_of_a_group_too_slow_for_its_lease_names_its_links() {
    let scratch = Scratch::new("slow-links-refused");
    let pki = pki("slow-links-refused-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let (_relays, nodes) = slow_group(&scratch, &pki, &runtime, SLOWER);
    assert!(eventually(|| nodes.iter().all(|n| n.kept.all().iter().any(|e| e.contains("SlowLink")))), "no link told slow");
    let mut refused = None;
    let named = eventually(|| {
        let Some(node) = nodes.iter().find(|n| n.serves()) else { return false };
        let failed = node.db.session("Y").open_cursor("SELECT COUNT(*) FROM INFORMATION_SCHEMA.SCHEMATA").err();
        refused = failed.map(|e| (e.code, e.state, e.msg));
        refused.as_ref().is_some_and(|(_, _, msg)| msg.contains("RULES.md D4061"))
    });
    assert!(named, "the refusal names no cause: {refused:?}");
    let (code, state, msg) = refused.unwrap();
    assert_eq!((code, state), (Code::Connection, Some(SqlState::CONNECTION_FAILURE)), "{msg}");
    assert!(msg.contains("lately confirmed") && msg.contains(&format!("REPLICATION.TICK_MS {TICK} allows")), "{msg}");
    assert!(msg.contains("member "), "{msg}");
    for node in nodes {
        node.stop();
    }
}
