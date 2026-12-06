//! A cluster of processes that sends each client to its range's writer,
//! serves a client that asks for no capability whatever bounds a range
//! keeps, and splits and merges its ranges (RULES.md D3610, D3614, D3615,
//! D3619). A client is told one compute node alone.

use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use turborel_client::connection::{self, Connection, Mechanism, Outcome, Trust};
use turborel_client::ranges::{Proof, RangeError, Ranges, SCHEMA_DEFAULT, State, at, in_the_clear, through};
use turborel_client::settings::Settings;
use turborel_client::told::Offer;

use super::{Cluster, eventually, told_again};

/// The accounts, `a0` up.
const ACCOUNTS: [&str; 8] = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"];
/// How long a step of a move waits on others (RULES.md D3924).
const WAIT: Duration = Duration::from_secs(2);

/// A client of the cluster's ranges told compute node 1's address alone,
/// its transactions run on range 1's writer.
fn routed(cluster: &Cluster) -> Arc<Ranges> {
    let proof: Proof = Arc::new(|| -> Box<dyn Mechanism> { Box::new(Trust) });
    let connect = through(vec![format!("127.0.0.1:{}", cluster.nodes.ports.compute[0])], "X", (in_the_clear(), proof));
    Arc::new(Ranges::new(at(Arc::clone(&connect), 1), SCHEMA_DEFAULT).reaching(connect, WAIT))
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

/// The accounts' total, read in one transaction on range 1, read again as
/// a client is told to.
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

/// Opens a connection to the compute node at `port` as a client of an
/// earlier release would, asking for no capability, `range` among them.
fn unaware(port: u16) -> Result<(), String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    Connection::open_offering(stream, ("X", &mut Trust), Offer::none()).map(drop).map_err(|refused| refused.sqlstate)
}

/// The keys range `range`'s table KV holds, read at its compute node.
fn keys_of(cluster: &Cluster, range: usize) -> Vec<String> {
    let mut c = connection::connect(("127.0.0.1", cluster.nodes.ports.compute[range - 1]), "X", &mut Trust).unwrap();
    match c.query("SELECT K FROM RANGES.KV ORDER BY K").unwrap() {
        Outcome::Rows { rows, .. } => rows.iter().map(|row| row[0].to_string()).collect(),
        Outcome::Done(_) => Vec::new(),
    }
}

/// `keys`, owned.
fn owned(keys: &[&str]) -> Vec<String> {
    keys.iter().map(|k| (*k).to_owned()).collect()
}

/// Verifies: [EXTENSION] RULES.md D3610, D3614, D3615, D3619. Compute node 1,
/// asked for range 2, refuses with SQLSTATE 08T03 naming range 2's
/// writer, serves range 1, and settings naming range 2 and compute node 1
/// alone reach range 2. A client asking for no capability, as one of an
/// earlier release, is served by either node, before range 1 keeps bounds
/// and after, and by range 2 once it was merged away. A client told
/// compute node 1 alone gives range 1 every key, writes eight accounts
/// there, splits range 1 at a4 into range 2, each account then held by
/// one range, and merges range 2 back, which is forwarded, every account
/// held by range 1 again and the total kept.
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
    let first = routed(&cluster);
    done(&cluster, "the ranges' tables are made", || first.prepare_ranges(&[1, 2]));
    let mut marked = connection::connect(("127.0.0.1", two), "X", &mut Trust).unwrap();
    marked.query("CREATE TABLE RANGES.RANGE_TWO (N INTEGER)").unwrap();
    marked.query("COMMIT").unwrap();
    let settings = Settings::from_uri(&format!("turborel://X@127.0.0.1:{one}/?range=2&tls_mode=disable")).unwrap();
    settings.connect().unwrap().query("SELECT COUNT(*) FROM RANGES.RANGE_TWO").unwrap();
    assert_eq!(unaware(one), Ok(()), "range 1 keeps no bounds yet");
    done(&cluster, "range 1 holds every key", || first.bound(1));
    assert_eq!(unaware(one), Ok(()), "range 1 keeps bounds and serves it");
    assert_eq!(unaware(two), Ok(()), "range 2 keeps none");
    done(&cluster, "the accounts are opened", || {
        let mut txn = first.begin();
        for account in ACCOUNTS {
            txn.put(account, "100");
        }
        txn.commit()
    });
    done(&cluster, "range 1 is split", || first.split(1, "a4", 2));
    assert_eq!((keys_of(&cluster, 1), keys_of(&cluster, 2)), (owned(&ACCOUNTS[..4]), owned(&ACCOUNTS[4..])));
    done(&cluster, "range 2 is merged into range 1", || first.merge(1, 2));
    assert_eq!(keys_of(&cluster, 1), owned(&ACCOUNTS), "range 1 holds every account once");
    assert!(keys_of(&cluster, 2).is_empty(), "range 2 holds none");
    assert_eq!(total(&cluster, &first), 800);
    assert_eq!(first.bounds(2).unwrap().map(|b| (b.state, b.peer)), Some((State::Forwarded, 1)));
    assert_eq!(unaware(two), Ok(()), "range 2 keeps bounds, forwarded, and serves it");
}
