//! A cluster of processes that sends each client to its range's writer
//! and serves a client that asks for no capability (RULES.md D3610,
//! D3619). A client is told one compute node alone. Keys handed between
//! ranges are tested where a cluster's ranges span one database.

use std::net::TcpStream;
use std::sync::Arc;

use turborel_client::connection::{self, Connection, Mechanism, Outcome, Trust};
use turborel_client::ranges::{Open, Proof, RangeError, Ranges, SCHEMA_DEFAULT, at, in_the_clear, through};
use turborel_client::settings::Settings;
use turborel_client::told::Offer;

use super::{ANSWER_WITHIN, Cluster, answered, eventually, told_again};

/// The accounts, `a0` up.
const ACCOUNTS: [&str; 8] = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"];

/// A client of the cluster's ranges told compute node 1's address alone,
/// its transactions run on range 1's writer, each wait on it bounded by
/// `ANSWER_WITHIN`.
fn routed(cluster: &Cluster) -> Arc<Ranges> {
    let proof: Proof = Arc::new(|| -> Box<dyn Mechanism> { Box::new(Trust) });
    let connect = through(vec![format!("127.0.0.1:{}", cluster.nodes.ports.compute[0])], "X", (in_the_clear(), proof));
    let reach = at(connect, 1);
    let open: Open = Arc::new(move || {
        let mut connection = reach()?;
        connection.set_read_timeout(Some(ANSWER_WITHIN))?;
        Ok(connection)
    });
    Arc::new(Ranges::new(open, SCHEMA_DEFAULT))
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
    let stream = answered(TcpStream::connect(("127.0.0.1", port)).unwrap());
    Connection::open_offering(stream, ("X", &mut Trust), Offer::none()).map(drop).map_err(|refused| refused.sqlstate)
}

/// The keys range `range`'s table KV holds, read at its compute node.
fn keys_of(cluster: &Cluster, range: usize) -> Vec<String> {
    let mut c = connection::connect(("127.0.0.1", cluster.nodes.ports.compute[range - 1]), "X", &mut Trust).unwrap();
    c.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
    match c.query("SELECT K FROM KV.KV ORDER BY K").unwrap() {
        Outcome::Rows { rows, .. } => rows.iter().map(|row| row[0].to_string()).collect(),
        Outcome::Done(_) => Vec::new(),
    }
}

/// Verifies: [EXTENSION] RULES.md D3610, D3619. Compute node 1, asked for
/// range 2, refuses with SQLSTATE 08T03 naming range 2's writer, serves
/// range 1, and settings naming range 2 and compute node 1 alone reach
/// range 2. A client asking for no capability, as one of an earlier
/// release, is served by either node. A client told compute node 1 alone
/// writes eight accounts on range 1, which holds each once, and reads
/// their total back.
#[test]
fn any_node_sends_a_client_to_its_range() {
    let cluster = Cluster::start();
    cluster.ready();
    let [one, two] = cluster.nodes.ports.compute;
    let stream = answered(TcpStream::connect(("127.0.0.1", one)).unwrap());
    let refused = Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(2)).unwrap_err();
    assert_eq!(refused.sqlstate, "08T03", "{refused}");
    assert_eq!(refused.diagnostics.as_ref().and_then(|told| told.detail.clone()), Some(format!("localhost:{two}")));
    let stream = answered(TcpStream::connect(("127.0.0.1", one)).unwrap());
    Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(1)).unwrap().query("VALUES 1").unwrap();
    let first = routed(&cluster);
    cluster.prepares(&first);
    let mut marked = connection::connect(("127.0.0.1", two), "X", &mut Trust).unwrap();
    marked.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
    marked.query("CREATE SCHEMA RANGES CREATE TABLE RANGE_TWO (N INTEGER)").unwrap();
    marked.query("COMMIT").unwrap();
    let settings = Settings::from_uri(&format!("turborel://X@127.0.0.1:{one}/?range=2&tls_mode=disable")).unwrap();
    let mut counted = settings.connect().unwrap();
    counted.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
    counted.query("SELECT COUNT(*) FROM RANGES.RANGE_TWO").unwrap();
    assert_eq!(unaware(one), Ok(()), "range 1 serves it");
    assert_eq!(unaware(two), Ok(()), "range 2 serves it");
    done(&cluster, "the accounts are opened", || {
        let mut txn = first.begin();
        for account in ACCOUNTS {
            txn.put(account, "100");
        }
        txn.commit()
    });
    let owned: Vec<String> = ACCOUNTS.iter().map(|k| (*k).to_owned()).collect();
    assert_eq!(keys_of(&cluster, 1), owned, "range 1 holds every account once");
    assert_eq!(total(&cluster, &first), 800);
}
