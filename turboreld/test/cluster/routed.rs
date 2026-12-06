//! A cluster of processes that sends each client to its range's writer,
//! and splits and merges its ranges while clients write (RULES.md D3610,
//! D3614, D3615). A client is told one compute node alone.

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use turborel_client::connection::{self, Connection, Mechanism, Outcome, Trust};
use turborel_client::ranges::{Proof, RangeError, Ranges, Route, SCHEMA_DEFAULT, State, in_the_clear, through};
use turborel_client::settings::Settings;
use turborel_client::told::Offer;

use super::{Cluster, eventually, told_again};

/// The accounts, `a0` up.
const ACCOUNTS: [&str; 8] = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"];

/// A client of the cluster's ranges, `me` its number, told compute node
/// 1's address alone, every key sent to range 1 first.
fn routed(cluster: &Cluster, me: u64) -> Arc<Ranges> {
    let proof: Proof = Arc::new(|| -> Box<dyn Mechanism> { Box::new(Trust) });
    let connect = through(vec![format!("127.0.0.1:{}", cluster.nodes.ports.compute[0])], "X", (in_the_clear(), proof));
    let route: Route = Arc::new(|_: &str| 1);
    Arc::new(Ranges::new(connect, route, SCHEMA_DEFAULT, (me, Duration::from_secs(2))))
}

/// `step` run until it is done, run again while it fails as a client is
/// told to run it again, or failing the test telling every node's
/// diagnostics.
fn done(cluster: &Cluster, what: &str, mut step: impl FnMut() -> Result<(), RangeError>) {
    let mut last = None;
    let finished = || {
        let outcome = step();
        let again = outcome.as_ref().is_err_and(told_again);
        last = outcome.err();
        last.is_none() || !again
    };
    assert!(eventually(finished) && last.is_none(), "{what}: {last:?}\n{}", cluster.told());
}

/// The accounts' total, read in one transaction, read again as a client
/// is told to.
fn total(cluster: &Cluster, ranges: &Arc<Ranges>) -> i64 {
    let mut sum = 0;
    done(cluster, "an audit", || {
        let mut txn = ranges.begin();
        let mut read = 0;
        for account in ACCOUNTS {
            read += txn.get(account)?.unwrap_or_default().parse::<i64>().unwrap_or_default();
        }
        txn.commit()?;
        sum = read;
        Ok(())
    });
    sum
}

/// Transfers between the accounts by client `me` until `stop`, giving how
/// many committed. A failure a client is told to run again is passed.
fn transfers(ranges: &Arc<Ranges>, me: usize, stop: &AtomicBool) -> u32 {
    let (mut committed, mut i) = (0_u32, me);
    while !stop.load(Ordering::Acquire) {
        let (from, to) = (ACCOUNTS[i % ACCOUNTS.len()], ACCOUNTS[(i * 3 + 1) % ACCOUNTS.len()]);
        i += 1;
        if from == to {
            continue;
        }
        let moved = (|| {
            let mut txn = ranges.begin();
            let a: i64 = txn.get(from)?.unwrap_or_default().parse().unwrap();
            let b: i64 = txn.get(to)?.unwrap_or_default().parse().unwrap();
            txn.put(from, &(a - 1).to_string());
            txn.put(to, &(b + 1).to_string());
            txn.commit()
        })();
        match moved {
            Ok(()) => committed += 1,
            Err(e) => assert!(told_again(&e), "a transfer by client {me} failed: {e}"),
        }
    }
    committed
}

/// Opens a connection to the compute node at `port` as a client of an
/// earlier release would, asking for no capability, `range` among them.
fn unaware(port: u16) -> Result<(), String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    Connection::open_offering(stream, ("X", &mut Trust), Offer::none()).map(drop).map_err(|refused| refused.sqlstate)
}

/// The keys range `range`'s table KV holds, read at its compute node.
fn keys_of(cluster: &Cluster, range: usize) -> Vec<String> {
    let mut c = connection::connect(("127.0.0.1", cluster.nodes.ports.compute[range - 1]), "X", &mut Trust).unwrap();
    match c.query("SELECT K FROM RANGES.KV").unwrap() {
        Outcome::Rows { rows, .. } => rows.iter().map(|row| row[0].to_string()).collect(),
        Outcome::Done(_) => Vec::new(),
    }
}

/// Verifies: [EXTENSION] RULES.md D3610, D3614, D3615, D3619. Compute node 1,
/// asked for range 2, refuses with SQLSTATE 08T03 naming range 2's
/// writer, serves range 1, and settings naming range 2 and compute node 1
/// alone reach range 2. Clients told compute node 1 alone move amounts
/// between eight accounts held by range 1 while range 1 is split at a4
/// into range 2 and range 2 merged back into it. The total holds, every
/// account is held by one range only, and range 2 sends every step on. A
/// client asking for no capability, as one of an earlier release, is
/// served by a range until it keeps bounds, and refused with SQLSTATE 08T04
/// from then on.
#[test]
fn any_node_sends_a_client_to_its_range_as_ranges_split_and_merge() {
    let cluster = Cluster::start();
    cluster.ready();
    let [one, two] = cluster.nodes.ports.compute;
    let stream = TcpStream::connect(("127.0.0.1", one)).unwrap();
    let refused = Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(2)).unwrap_err();
    assert_eq!(refused.sqlstate, "08T03", "{refused}");
    assert_eq!(refused.diagnostics.as_ref().and_then(|told| told.detail.clone()), Some(format!("localhost:{two}")));
    let stream = TcpStream::connect(("127.0.0.1", one)).unwrap();
    Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(1)).unwrap().query("VALUES 1").unwrap();
    let first = routed(&cluster, 0);
    cluster.prepares(&first);
    let mut marked = connection::connect(("127.0.0.1", two), "X", &mut Trust).unwrap();
    marked.query("CREATE TABLE RANGES.RANGE_TWO (N INTEGER)").unwrap();
    marked.query("COMMIT").unwrap();
    let settings = Settings::from_uri(&format!("turborel://X@127.0.0.1:{one}/?range=2&tls_mode=disable")).unwrap();
    settings.connect().unwrap().query("SELECT COUNT(*) FROM RANGES.RANGE_TWO").unwrap();
    assert_eq!(unaware(one), Ok(()), "range 1 keeps no bounds yet");
    done(&cluster, "range 1 holds every key", || first.bound(1));
    assert_eq!(unaware(one), Err("08T04".to_owned()), "range 1 keeps bounds");
    assert_eq!(unaware(two), Ok(()), "range 2 keeps none");
    done(&cluster, "the accounts are opened", || {
        let mut txn = first.begin();
        for account in ACCOUNTS {
            txn.put(account, "100");
        }
        txn.commit()
    });
    let stop = AtomicBool::new(false);
    let committed: u32 = std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=3_usize)
            .map(|me| {
                let (ranges, stop) = (routed(&cluster, u64::try_from(me).unwrap()), &stop);
                scope.spawn(move || transfers(&ranges, me, stop))
            })
            .collect();
        // Each phase runs long enough for transfers to commit on a loaded
        // machine, three clients contending for eight accounts.
        std::thread::sleep(Duration::from_millis(1500));
        done(&cluster, "range 1 is split", || first.split(1, "a4", 2));
        std::thread::sleep(Duration::from_millis(1500));
        done(&cluster, "range 2 is merged into range 1", || first.merge(1, 2));
        std::thread::sleep(Duration::from_millis(1000));
        stop.store(true, Ordering::Release);
        workers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    assert!(committed > 5, "{committed} transfers committed");
    assert_eq!(total(&cluster, &first), 800);
    let (held_one, held_two) = (keys_of(&cluster, 1), keys_of(&cluster, 2));
    assert!(ACCOUNTS.iter().all(|a| held_one.iter().filter(|k| *k == a).count() == 1), "range 1 holds {held_one:?}");
    assert!(held_two.is_empty(), "range 2 holds {held_two:?}");
    assert_eq!(first.bounds(2).unwrap().map(|b| (b.state, b.peer)), Some((State::Forwarded, 1)));
    assert_eq!(unaware(two), Err("08T04".to_owned()), "range 2 keeps bounds, forwarded");
}
