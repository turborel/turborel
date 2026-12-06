//! A replica group whose members are reached through relays, each a
//! member's stable address (RULES.md D1620, D1621). A relay never carries
//! a connection's end, so a member stopped, or its links silenced, leaves
//! the others' connections to it open and silent, as an address that drops
//! every packet does. A member made again at a new address is reached
//! within a few ticks, and joins the group's view, which a primary serves
//! throughout. A member that hears nothing on its links, though the
//! others hear it, has them made again, and deposes no primary. A member
//! removed just after it was made again at a new address is told so and
//! serves nothing, though the new members are no quorum yet.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use turborel::db::Database;
use turborel::error::{Code, SqlState};
use turborel_replication::vr::VIEW_TIMEOUT_TICKS;
use turborel_server::settings::LISTEN;
use turborel_test_support::database::rows;
use turborel_test_support::relay::Relay;

use crate::common::{Pki, Scratch, pki};
use crate::replication::{Node, eventually, ports, release, start_with};

/// The milliseconds of a tick, as `start_with` sets REPLICATION.TICK_MS.
const TICK: u64 = 50;

/// A view timeout of ticks of `TICK`.
fn view_timeout() -> Duration {
    Duration::from_millis(TICK * VIEW_TIMEOUT_TICKS)
}

/// The time within which a member serves after another is made again. A
/// primary made again is given up a view timeout after it stopped, and
/// the view change after takes a few ticks more, so twice a view timeout.
fn elected() -> Duration {
    view_timeout() * 2
}

/// The loopback address at `port`.
fn local(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

/// The time within which a member whose links were silenced is heard
/// again (RULES.md D1621, D4060). A link may keep a silence of up to a
/// view timeout, as long as the round trips measured to its member allow,
/// is made again a tick after, and its connection and the answer to its
/// offer each have a step of up to a view timeout. A round trip is measured as a link is made, so one made
/// as its member starts takes in that member's start, which on a loaded
/// host is hundreds of milliseconds on loopback, three to six ticks.
fn made_again() -> Duration {
    view_timeout() * 3 + Duration::from_millis(TICK * 3)
}

/// A group of three reached through relays.
struct Group<'a> {
    scratch: &'a Scratch,
    pki: Option<&'a Pki>,
    runtime: &'a tokio::runtime::Runtime,
    relays: Vec<Relay>,
    nodes: Vec<Option<Node>>,
}

impl<'a> Group<'a> {
    /// Three new members, each listening at a port of its own and named by
    /// its relay's.
    fn new(scratch: &'a Scratch, pki: Option<&'a Pki>, runtime: &'a tokio::runtime::Runtime) -> Group<'a> {
        let listening = ports(3);
        let relays: Vec<Relay> = listening.iter().map(|&p| Relay::new(local(p))).collect();
        let mut group = Group { scratch, pki, runtime, relays, nodes: Vec::new() };
        for (me, &port) in (1..=3).zip(&listening) {
            let node = group.start(me, port, true);
            group.nodes.push(Some(node));
        }
        group
    }

    /// Member `me` started listening at `port`, named by its relay.
    fn start(&self, me: u32, port: u16, new_group: bool) -> Node {
        let named: Vec<u16> = self.relays.iter().map(Relay::port).collect();
        let listen = format!("127.0.0.1:{port}");
        release(port);
        start_with(self.scratch, (me, &named), (self.pki, self.runtime), (new_group, &[(LISTEN, &listen)]))
    }

    /// The members up.
    fn up(&self) -> Vec<&Node> {
        self.nodes.iter().flatten().collect()
    }

    /// The views the members up know, each from its REPLICAS row.
    fn views(&self) -> Vec<Option<String>> {
        let own = "SELECT VIEW_NUMBER FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'YES'";
        self.up().iter().map(|n| rows(&n.db.session("OWNER"), own).ok().and_then(|r| r.first().cloned())).collect()
    }

    /// Whether a member serves, and every member knows its view.
    fn agreed(&self) -> bool {
        let views = self.views();
        self.up().iter().any(|n| n.serves()) && views.iter().all(|v| v.is_some() && *v == views[0])
    }

    /// The databases of the members up.
    fn databases(&self) -> Vec<Database> {
        self.up().iter().map(|n| n.db.clone()).collect()
    }
}

/// Writes rows into T on whichever member serves, keeping the keys whose
/// commit was acknowledged, until it is stopped. It holds the databases'
/// lock through each write, so one taken from them is written no more once
/// the lock is had.
struct Writer {
    stop: Arc<AtomicBool>,
    acknowledged: Arc<Mutex<BTreeSet<u64>>>,
    thread: JoinHandle<()>,
}

impl Writer {
    /// A writer to the databases `to` holds.
    fn start(to: &Arc<Mutex<Vec<Database>>>) -> Writer {
        let (stop, acknowledged) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(BTreeSet::new())));
        let (stopping, keeping, dbs) = (Arc::clone(&stop), Arc::clone(&acknowledged), Arc::clone(to));
        let thread = std::thread::spawn(move || {
            let mut key = 0_u64;
            while !stopping.load(Ordering::SeqCst) {
                key += 1;
                if dbs.lock().unwrap().iter().any(|db| written(db, key)) {
                    keeping.lock().unwrap().insert(key);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Writer { stop, acknowledged, thread }
    }

    /// Stops it, and gives the keys acknowledged.
    fn stop(self) -> BTreeSet<u64> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.join().unwrap();
        self.acknowledged.lock().unwrap().clone()
    }
}

/// Whether `key` was written into T on `db` and its commit acknowledged.
fn written(db: &Database, key: u64) -> bool {
    let s = db.session("Y");
    s.run(&format!("INSERT INTO T VALUES ({key})")).is_ok() && s.commit().is_ok()
}

/// The owner made, and table T of Y created, on the member serving, each
/// made again on whichever serves should a view change end a commit.
fn prepared(group: &Group<'_>) {
    on_primary_of(group, |db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            db.create_user("OWNER", b"x").map_err(|e| e.code)?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        db.schema("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE T (K INTEGER NOT NULL UNIQUE)").map(drop).map_err(|e| e.code)
    });
}

/// `work` done on the member serving, as `on_primary` does it.
fn on_primary_of(group: &Group<'_>, work: impl Fn(&Database) -> Result<(), Code>) {
    let up = group.up();
    let found = eventually(|| up.iter().any(|n| n.serves() && work(&n.db).is_ok()));
    assert!(found, "no member serves and commits");
}

/// Verifies: [DESIGN] RULES.md D1620, D1621, D1622. Three members with
/// mutual TLS, each named by a relay, under a steady load of writes. Each
/// in turn is stopped and made again at a new address, its relay pointed
/// there, and every connection to its old one left open and silent. After
/// each, a member serves within two view timeouts of the restart, the
/// time a primary lost takes to be given up and replaced, every
/// member reaches the view it serves, and no write whose commit was
/// acknowledged is lost from any member.
#[test]
fn members_made_again_at_new_addresses_rejoin_the_group() {
    let scratch = Scratch::new("replication-moved");
    let pki = pki("replication-moved-pki");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let mut group = Group::new(&scratch, Some(&pki), &runtime);
    prepared(&group);
    let dbs = Arc::new(Mutex::new(group.databases()));
    let writer = Writer::start(&dbs);
    for index in 0..3 {
        std::thread::sleep(view_timeout());
        let node = group.nodes[index].take().unwrap();
        *dbs.lock().unwrap() = group.databases();
        node.stop();
        let port = ports(1)[0];
        group.relays[index].point(local(port));
        let me = u32::try_from(index + 1).unwrap();
        let again = group.start(me, port, false);
        let restarted = Instant::now();
        dbs.lock().unwrap().push(again.db.clone());
        group.nodes[index] = Some(again);
        while !group.up().iter().any(|n| n.serves()) {
            assert!(restarted.elapsed() <= elected(), "no member serves within two view timeouts of member {me}'s restart");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(eventually(|| group.agreed()), "member {me} made again: the views {:?}", group.views());
    }
    let acknowledged = writer.stop();
    assert!(!acknowledged.is_empty(), "writes were acknowledged");
    for node in group.up() {
        let held = || -> BTreeSet<u64> { node.rows("SELECT K FROM T").unwrap_or_default().iter().filter_map(|k| k.parse().ok()).collect() };
        assert!(eventually(|| held().is_superset(&acknowledged)), "{:?} of {acknowledged:?}", held());
    }
    for node in group.nodes.into_iter().flatten() {
        node.stop();
    }
}

/// Verifies: [DESIGN] RULES.md D1620, D1621, D4060, D4182. Three members in the clear,
/// each named by a relay. Each relay in turn silences every connection to
/// its member, both ways, its sockets held open. That member then hears
/// none of the others, though they hear it, as one whose incoming links
/// were cut without a close. Its links are made again within the time
/// their measured round trips allow (`made_again`), a view timeout where
/// they are short, so it hears the others again, a write commits, and no view
/// changes, the member asking for a change finding no quorum willing,
/// and the primary so silenced made again before it falls silent at two
/// view timeouts (RULES.md D4182).
#[test]
fn links_heard_from_no_more_are_made_again() {
    let scratch = Scratch::new("replication-silenced");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let group = Group::new(&scratch, None, &runtime);
    prepared(&group);
    for (index, relay) in group.relays.iter().enumerate() {
        assert!(eventually(|| group.agreed()), "{:?}", group.views());
        let before = group.views();
        relay.silence();
        let silenced = Instant::now();
        let recent = format!("SELECT COUNT(*) FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'NO' AND LAST_HEARD_MS < {}", TICK * 2);
        let node = group.nodes[index].as_ref().unwrap();
        std::thread::sleep(Duration::from_millis(TICK * 3));
        let hears = || rows(&node.db.session("OWNER"), &recent) == Ok(vec!["2".to_owned()]);
        let links = "SELECT MEMBER, IS_CONNECTED, LAST_HEARD_MS, ROUND_TRIP_MS FROM INFORMATION_SCHEMA.REPLICAS WHERE IS_SELF = 'NO'";
        while !hears() {
            let seen = || group.up().iter().map(|n| rows(&n.db.session("OWNER"), links)).collect::<Vec<_>>();
            assert!(
                silenced.elapsed() <= made_again(),
                "member {} hears the others again within the time its links' round trips allow: {:?}",
                index + 1,
                seen()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        on_primary_of(&group, |db| {
            let s = db.session("Y");
            s.run(&format!("INSERT INTO T VALUES ({index})")).map_err(|e| e.code)?;
            s.commit().map_err(|e| e.code)
        });
        assert_eq!(group.views(), before, "no view changed as member {}'s links were silenced", index + 1);
    }
    for node in group.nodes.into_iter().flatten() {
        node.stop();
    }
}

/// Verifies: [DESIGN] RULES.md D3330, D3331, D57, D1621. Three members in
/// the clear, each named by a relay. The third is stopped and made again
/// at a new address, its relay pointed there, and rejoins the group's
/// view. The second is then stopped, and the third removed on the first,
/// the group of the first and the second. The third enters the epoch,
/// which only the first is normal in, no quorum of its two members. It is
/// told `removed` all the same, and refuses a read with SQLCODE -917 and
/// SQLSTATE TBR04, while the first refuses nothing as removed.
///
/// Regression test (R-TEST-7). The member removed was told nothing until
/// a quorum of the new members was normal, so with the second down it
/// served on, as one did in a run of the fault suite.
#[test]
fn a_member_removed_after_moving_to_a_new_address_stops_serving() {
    let scratch = Scratch::new("replication-moved-removed");
    let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
    let mut group = Group::new(&scratch, None, &runtime);
    prepared(&group);
    group.nodes[2].take().unwrap().stop();
    let port = ports(1)[0];
    group.relays[2].point(local(port));
    group.nodes[2] = Some(group.start(3, port, false));
    assert!(eventually(|| group.agreed()), "member 3 made again: the views {:?}", group.views());
    group.nodes[1].take().unwrap().stop();
    let kept: Vec<String> = group.relays[..2].iter().enumerate().map(|(n, r)| format!("{}=localhost:{}", n + 1, r.port())).collect();
    let change = format!("ALTER DATABASE REPLICATION MEMBERS '{}'", kept.join(","));
    on_primary_of(&group, |db| db.session("OWNER").run(&change).map(drop).map_err(|e| e.code));
    let third = group.nodes[2].as_ref().unwrap();
    assert!(eventually(|| third.kept.all().iter().any(|e| e.contains("Removed"))), "{:?}", third.kept.all());
    let refused = third.db.session("OWNER").run("SELECT COUNT(*) FROM INFORMATION_SCHEMA.REPLICAS").err();
    let refused = refused.map(|e| (e.code, e.sqlstate()));
    assert_eq!(refused, Some((Code::TransactionState, SqlState::REMOVED)), "removed: not even a read");
    // The first, a member still, refuses nothing as removed, though with
    // the second down it may refuse a read for want of a quorum.
    let first = group.nodes[0].as_ref().unwrap();
    let state = first.db.session("OWNER").run("SELECT COUNT(*) FROM INFORMATION_SCHEMA.REPLICAS").err().map(|e| e.sqlstate());
    assert_ne!(state, Some(SqlState::REMOVED), "the first is no member removed");
    for node in group.nodes.into_iter().flatten() {
        node.stop();
    }
}
