//! A cluster of processes that sends each client to its range's writer,
//! and splits and merges its ranges while clients write (RULES.md D3610,
//! D3614, D3615). A client is told one compute node alone.

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use turborel_client::connection::{Connection, Mechanism, Outcome, Trust};
use turborel_client::ranges::{Proof, RangeError, Ranges, Route, SCHEMA_DEFAULT, State, in_the_clear, through};
use turborel_client::settings::Settings;
use turborel_client::told::Offer;

use super::{Cluster, eventually, told_again};

/// The accounts, `a0` up.
const ACCOUNTS: [&str; 8] = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"];
/// The transfers committed before the split, after it and after the
/// merge, each phase running until its own have committed.
const PER_PHASE: u32 = 2;
/// The clients' records' deadline, and so their wait limit (RULES.md
/// D3924).
const DEADLINE: Duration = Duration::from_secs(2);
/// The longest a node waits for most log nodes, CLUSTER.LOG_WAIT_MS's
/// default, which the cluster keeps (RULES.md D3923).
const LOG_WAIT: Duration = Duration::from_secs(10);
/// The steps of a transfer: its two reads, its record, a prepare of each
/// of the two ranges it may write, and its decision.
const TRANSFER_STEPS: u32 = 6;
/// How long a phase waits for its transfers. A step waits on another's
/// work at most the clients' wait limit, past which it is refused to be
/// run again (D3924), and its commit waits on the log nodes at most
/// `LOG_WAIT` (D3923), so each transfer of a phase commits or is refused
/// within its steps' waits.
const PHASE_WAIT: Duration = DEADLINE.saturating_add(LOG_WAIT).saturating_mul(TRANSFER_STEPS.saturating_mul(PER_PHASE));

/// A client of the cluster's ranges, `me` its number, told compute node
/// 1's address alone, every key sent to range 1 first.
fn routed(cluster: &Cluster, me: u64) -> Arc<Ranges> {
    let proof: Proof = Arc::new(|| -> Box<dyn Mechanism> { Box::new(Trust) });
    let connect = through(vec![format!("127.0.0.1:{}", cluster.nodes.ports.compute[0])], "X", (in_the_clear(), proof));
    let route: Route = Arc::new(|_: &str| 1);
    Arc::new(Ranges::new(connect, route, SCHEMA_DEFAULT, (me, DEADLINE)))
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

/// Transfers between the accounts by client `me` until `stop`, each one
/// committed counted in `committed`. A failure a client is told to run
/// again is passed.
fn transfers(ranges: &Arc<Ranges>, me: usize, (stop, committed): (&AtomicBool, &AtomicU32)) {
    let mut i = me;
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
            Ok(()) => {
                committed.fetch_add(1, Ordering::AcqRel);
            }
            Err(e) => assert!(told_again(&e), "a transfer by client {me} failed: {e}"),
        }
    }
}

/// Waits until `PER_PHASE` more transfers have committed than had now,
/// for `PHASE_WAIT` at most, failing the test telling every node's
/// diagnostics if they do not.
fn phase(cluster: &Cluster, what: &str, committed: &AtomicU32) {
    let (began, target) = (Instant::now(), committed.load(Ordering::Acquire).saturating_add(PER_PHASE));
    while committed.load(Ordering::Acquire) < target {
        let waited = began.elapsed();
        let seen = committed.load(Ordering::Acquire);
        assert!(waited < PHASE_WAIT, "{what}: {seen} transfers committed in {waited:?}\n{}", cluster.told());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Stops the clients' transfers as it is dropped, so a phase that fails
/// the test ends them and the threads' scope ends too.
struct Stops<'a>(&'a AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Opens a connection to the compute node at `port` as a client of an
/// earlier release would, asking for no capability, that of ranges among them,
/// naming range `range`'s database.
fn unaware(port: u16, range: u64) -> Result<(), String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let offer = Offer::none().database(&format!("RANGE_{range}"));
    Connection::open_offering(stream, ("X", &mut Trust), offer).map(drop).map_err(|refused| refused.sqlstate)
}

/// A connection to the node at `port` naming range `range`.
fn naming(port: u16, range: u64) -> Connection<TcpStream> {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    Connection::open_offering(stream, ("X", &mut Trust), Offer::default().range(range)).unwrap()
}

/// The keys range `range`'s table KV holds, read at its compute node.
fn keys_of(cluster: &Cluster, range: usize) -> Vec<String> {
    let mut c = naming(cluster.nodes.ports.compute[range - 1], u64::try_from(range).unwrap());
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
/// into range 2 and range 2 merged back into it, two transfers committing
/// before the split, after it and after the merge, each two within the
/// clients' and the log nodes' waits. The total holds, every
/// account is held by one range only, and range 2 sends every step on. A
/// client asking for no capability, as one of an earlier release, naming
/// a range's database, is served by it until it keeps bounds, and refused
/// with SQLSTATE 08T04 from then on (RULES.md D4122).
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
    let mut marked = naming(two, 2);
    marked.query("CREATE TABLE RANGES.RANGE_TWO (N INTEGER)").unwrap();
    marked.query("COMMIT").unwrap();
    let settings = Settings::from_uri(&format!("turborel://X@127.0.0.1:{one}/?range=2&tls_mode=disable")).unwrap();
    settings.connect().unwrap().query("SELECT COUNT(*) FROM RANGES.RANGE_TWO").unwrap();
    assert_eq!(unaware(one, 1), Ok(()), "range 1 keeps no bounds yet");
    done(&cluster, "range 1 holds every key", || first.bound(1));
    assert_eq!(unaware(one, 1), Err("08T04".to_owned()), "range 1 keeps bounds");
    assert_eq!(unaware(two, 2), Ok(()), "range 2 keeps none");
    done(&cluster, "the accounts are opened", || {
        let mut txn = first.begin();
        for account in ACCOUNTS {
            txn.put(account, "100");
        }
        txn.commit()
    });
    let (stop, committed) = (AtomicBool::new(false), AtomicU32::new(0));
    std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=3_usize)
            .map(|me| {
                let (ranges, shared) = (routed(&cluster, u64::try_from(me).unwrap()), (&stop, &committed));
                scope.spawn(move || transfers(&ranges, me, shared))
            })
            .collect();
        let stops = Stops(&stop);
        // Each phase runs until its transfers have committed, not for a
        // time, as three clients contending for eight accounts commit at a
        // rate that varies with the machine's load.
        phase(&cluster, "transfers before the split", &committed);
        done(&cluster, "range 1 is split", || first.split(1, "a4", 2));
        phase(&cluster, "transfers after the split", &committed);
        done(&cluster, "range 2 is merged into range 1", || first.merge(1, 2));
        phase(&cluster, "transfers after the merge", &committed);
        drop(stops);
        for worker in workers {
            worker.join().unwrap();
        }
    });
    assert_eq!(total(&cluster, &first), 800);
    let (held_one, held_two) = (keys_of(&cluster, 1), keys_of(&cluster, 2));
    assert!(ACCOUNTS.iter().all(|a| held_one.iter().filter(|k| *k == a).count() == 1), "range 1 holds {held_one:?}");
    assert!(held_two.is_empty(), "range 2 holds {held_two:?}");
    assert_eq!(first.bounds(2).unwrap().map(|b| (b.state, b.peer)), Some((State::Forwarded, 1)));
    assert_eq!(unaware(two, 2), Err("08T04".to_owned()), "range 2 keeps bounds, forwarded");
}
