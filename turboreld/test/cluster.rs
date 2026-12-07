//! The program as the nodes of a cluster, each a process of its own
//! (RULES.md D3100 to D3109). Three log nodes, a page node keeping ranges
//! 1 and 2, and a compute node writing each range link over mutual TLS.
//! Clients run transactions over both ranges while nodes are killed
//! outright and started again: a compute node, which another started in a
//! new directory replaces with no data moved, a log node, and the page
//! node; and while range 1's compute node is cut off from every log and
//! page node and joined again. The history checker finds nothing
//! SERIALIZABLE excludes, and the bank's total holds. A client sent to its
//! range's writer by any node, and ranges split and merged as clients
//! write, are in `cluster/routed.rs`, and a range dropped and named again
//! in `cluster/dropped.rs`. A follower and a standby given the database's
//! settings at start are in `cluster/followed.rs`.

mod dropped;
mod followed;
mod links;
mod routed;

use std::fmt::Write as _;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use turborel_client::connection::Trust;
use turborel_client::ranges::{Connect, RangeError, Ranges, Route, SCHEMA_DEFAULT};
use turborel_client::target::{Target, connect_offering};
use turborel_client::timeouts::Timeouts;
use turborel_client::told::Offer;
use turborel_test_support::Scratch;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Level, check, run};
use turborel_test_support::ranges::RangesStore;
use turborel_test_support::tls::{Pki, pki};

use links::Link;

/// How long a node is given to start and serve.
const PATIENCE: Duration = Duration::from_secs(60);

/// The cluster's ports: log nodes', the page node's, compute nodes' SQL.
struct Ports {
    logs: Vec<u16>,
    pages: u16,
    compute: [u16; 2],
}

/// The command line of node `name` of the cluster, of role `role`, linking
/// to log nodes at `logs` and the page node at `pages`, with `more`
/// settings.
fn line(scratch: &Scratch, pki: &Pki, (name, role): (&str, &str), (logs, pages): (&[u16], u16), more: &[(&str, String)]) -> Vec<String> {
    let logs: Vec<String> = logs.iter().enumerate().map(|(n, p)| format!("{}=localhost:{p}", n + 1)).collect();
    let mut settings: Vec<(&str, String)> = vec![
        ("SERVER.TRUST_LOCAL", "ON".into()),
        ("SERVER.WORKERS", "2".into()),
        ("SERVER.TLS_CERTIFICATE", pki.chain.display().to_string()),
        ("SERVER.TLS_KEY", pki.key.display().to_string()),
        ("REPLICATION.CA", pki.authority.display().to_string()),
        ("REPLICATION.TICK_MS", "50".into()),
        ("CLUSTER.ROLE", role.into()),
        ("CLUSTER.LOG_NODES", logs.join(",")),
        ("CLUSTER.PAGE_NODES", format!("localhost:{pages}")),
        // Every node presents the one certificate, which names no role,
        // so the cluster is opened to it (RULES.md D3760).
        ("CLUSTER.CERTIFICATES", "OPEN".into()),
    ];
    settings.extend(more.iter().cloned());
    let mut line = vec!["--dir".to_owned(), scratch.path(name).display().to_string()];
    for (setting, value) in settings {
        line.extend(["--set".to_owned(), format!("{setting}={value}")]);
    }
    line.extend(["--log".to_owned(), scratch.path(&format!("{name}.log")).display().to_string()]);
    line
}

/// Where a cluster's nodes keep their files, and how they link.
struct Nodes {
    scratch: Scratch,
    pki: Pki,
    ports: Ports,
    /// Range 1's compute node's links to the log nodes, then the page node.
    cut: Vec<Link>,
}

/// The nodes of a cluster, each a process.
struct Cluster {
    nodes: Nodes,
    logs: Vec<Child>,
    pages: Child,
    compute: Vec<Child>,
    /// The directory of each range's compute node now, by range.
    serving: [String; 2],
}

/// The program run with `line`, as a process.
fn spawn(line: &[String]) -> Child {
    // What a node writes to its standard error, a failure to start among
    // it, is kept beside its log.
    let log = line.iter().skip_while(|a| *a != "--log").nth(1).unwrap();
    let errors = std::fs::OpenOptions::new().create(true).append(true).open(format!("{log}.err")).unwrap();
    Command::new(env!("CARGO_BIN_EXE_turboreld")).args(line).stdout(Stdio::null()).stderr(errors).spawn().unwrap()
}

impl Cluster {
    /// Starts every node.
    fn start() -> Cluster {
        let (scratch, pki) = (Scratch::new("turboreld-cluster"), pki("turboreld-cluster-pki"));
        // Each node's port is fixed before it starts, as the others name
        // it, and held until it is about to listen there (RULES.md D3230).
        let free = turborel_test_support::ports::ports(6);
        let ports = Ports { logs: free[..3].to_vec(), pages: free[3], compute: [free[4], free[5]] };
        let cut = ports.logs.iter().chain([&ports.pages]).map(|port| Link::to(*port)).collect();
        let nodes = Nodes { scratch, pki, ports, cut };
        let logs = (1..=3).map(|n| spawn(&nodes.log_line(n))).collect();
        let pages = spawn(&nodes.pages_line());
        let compute = (1..=2).map(|range| spawn(&nodes.compute_line(range, &format!("compute{range}")))).collect();
        Cluster { nodes, logs, pages, compute, serving: ["compute1".into(), "compute2".into()] }
    }

    /// A client of the cluster's ranges, `me` its number.
    fn client(&self, me: u64) -> Arc<Ranges> {
        let ports = self.nodes.ports.compute;
        let connect: Connect = Arc::new(move |range| {
            let port = ports[usize::try_from(range - 1).unwrap()];
            let at = Target::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
            let mut connection = connect_offering(&at, ("X", &mut Trust), (Timeouts::default(), Offer::default().range(range)))?;
            connection.set_read_timeout(Some(Duration::from_secs(10)))?;
            Ok(connection)
        });
        let route: Route = Arc::new(|key: &str| if key.bytes().last().unwrap_or(b'0').is_multiple_of(2) { 1 } else { 2 });
        Arc::new(Ranges::new(connect, route, SCHEMA_DEFAULT, (me, Duration::from_secs(2))))
    }

    /// Kills `child` outright, and waits for it.
    fn kill(child: &mut Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Commits a write to each range through `ranges`, run again as a
    /// client is told to, and reads it back, or fails telling every node's
    /// diagnostics. A key ending in an even digit is range 1's, an odd one
    /// range 2's. The write is the same each try, so one whose outcome was
    /// unknown is safe to run again.
    fn writes_each_range(&self, ranges: &Arc<Ranges>, value: &str) {
        let mut last = None;
        let commits = || {
            let mut txn = ranges.begin();
            txn.put("probe0", value);
            txn.put("probe1", value);
            let outcome = txn.commit();
            let again = outcome.as_ref().is_err_and(told_again);
            last = outcome.err();
            last.is_none() || !again
        };
        assert!(eventually(commits) && last.is_none(), "both ranges take a write: {last:?}\n{}", self.told());
        let want = (Ok(Some(value.to_string())), Ok(Some(value.to_string())));
        let mut read = None;
        let holds = || {
            let mut txn = ranges.begin();
            let got = (txn.get("probe0"), txn.get("probe1"));
            drop(txn.commit());
            let held = got == want;
            read = Some(got);
            held
        };
        assert!(eventually(holds), "both ranges hold the write committed: {read:?}\n{}", self.told());
    }

    /// Makes each range's tables through `ranges`, asked again as a client
    /// is told to, as making them is done once whatever the tries.
    fn prepares(&self, ranges: &Ranges) {
        let mut last = None;
        let made = || {
            let outcome = ranges.prepare_ranges(&[1_u64, 2_u64]);
            let again = outcome.as_ref().is_err_and(told_again);
            last = outcome.err();
            last.is_none() || !again
        };
        assert!(eventually(made) && last.is_none(), "the ranges are made: {last:?}\n{}", self.told());
    }

    /// Waits for each range's compute node now to say it listens for
    /// clients. A compute node listens only once its range takes writes
    /// (RULES.md D3111).
    fn ready(&self) {
        let says = |name: &String| {
            let told = std::fs::read_to_string(self.nodes.scratch.path(&format!("{name}.log.err"))).unwrap_or_default();
            told.contains("turboreld: listening at")
        };
        assert!(eventually(|| self.serving.iter().all(says)), "every compute node listens:\n{}", self.told());
    }

    /// Every node's diagnostics, for a test that fails.
    fn told(&self) -> String {
        let dir = std::fs::read_dir(self.nodes.scratch.path("")).unwrap();
        let told = |p: &std::path::Path| p.extension().is_some_and(|x| x == "log" || x == "err");
        let mut out = String::new();
        for path in dir.filter_map(Result::ok).map(|e| e.path()).filter(|p| told(p)) {
            writeln!(out, "{}:\n{}", path.display(), std::fs::read_to_string(&path).unwrap_or_default()).unwrap();
        }
        out
    }
}

impl Nodes {
    /// Log node `n`'s command line.
    fn log_line(&self, n: u64) -> Vec<String> {
        // Each node listens at the loopback address itself, not a name,
        // so the links a test cuts dial the very address it is bound to.
        let port = self.ports.logs[usize::try_from(n - 1).unwrap()];
        turborel_test_support::ports::release(port);
        let listen = format!("127.0.0.1:{port}");
        let more = [("CLUSTER.NODE", n.to_string()), ("CLUSTER.LISTEN", listen), ("SERVER.PORT", "0".into())];
        line(&self.scratch, &self.pki, (&format!("log{n}"), "LOG"), (&self.ports.logs, self.ports.pages), &more)
    }

    /// The page node's command line.
    fn pages_line(&self) -> Vec<String> {
        turborel_test_support::ports::release(self.ports.pages);
        let more =
            [("CLUSTER.LISTEN", format!("127.0.0.1:{}", self.ports.pages)), ("CLUSTER.RANGES", "1,2".into()), ("SERVER.PORT", "0".into())];
        line(&self.scratch, &self.pki, ("pages", "PAGES"), (&self.ports.logs, self.ports.pages), &more)
    }

    /// The command line of range `range`'s compute node, kept in the
    /// directory `name`. Range 1's links through the links a test cuts.
    fn compute_line(&self, range: u64, name: &str) -> Vec<String> {
        let port = self.ports.compute[usize::try_from(range - 1).unwrap()];
        turborel_test_support::ports::release(port);
        let more =
            [("CLUSTER.RANGES", range.to_string()), ("CLUSTER.ADDRESS", format!("localhost:{port}")), ("SERVER.PORT", port.to_string())];
        let linked: Vec<u16> = self.cut.iter().map(|link| link.port).collect();
        let links = if range == 1 { (&linked[..3], linked[3]) } else { (&self.ports.logs[..], self.ports.pages) };
        line(&self.scratch, &self.pki, (name, "COMPUTE"), links, &more)
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for child in self.logs.iter_mut().chain(self.compute.iter_mut()).chain([&mut self.pages]) {
            // A node killed already has nothing to kill.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Whether `done` comes true within `PATIENCE`.
/// Whether a client is told to run a transaction that failed so again:
/// one refused for a conflict (SQLSTATE 40001), one whose outcome is
/// unknown, or one refused while a range's compute node claims it again
/// (SQLSTATE class 25), as the operator's guide says.
fn told_again(e: &RangeError) -> bool {
    match e {
        RangeError::Conflict(_) | RangeError::Unknown(_) => true,
        RangeError::Failed(failure) => failure.sqlstate.starts_with("25"),
    }
}

fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < PATIENCE {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Faults, in turn, until `stop`: range 1's compute node killed and
/// another started in its place in a new directory, log node 3 killed and
/// started again, the page node killed and started again, and range 1's
/// compute node cut off from every log and page node and joined again.
fn faults(cluster: &mut Cluster, stop: &AtomicBool, round: &mut u32) {
    let pause = Duration::from_millis(800);
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(pause);
        match *round % 4 {
            0 => {
                Cluster::kill(&mut cluster.compute[0]);
                cluster.serving[0] = format!("compute1-{round}");
                cluster.compute[0] = spawn(&cluster.nodes.compute_line(1, &cluster.serving[0]));
            }
            1 => {
                for link in &cluster.nodes.cut {
                    link.cut();
                }
                std::thread::sleep(pause);
                for link in &cluster.nodes.cut {
                    link.join();
                }
            }
            2 => {
                Cluster::kill(&mut cluster.logs[2]);
                std::thread::sleep(pause);
                cluster.logs[2] = spawn(&cluster.nodes.log_line(3));
            }
            _ => {
                Cluster::kill(&mut cluster.pages);
                std::thread::sleep(pause);
                cluster.pages = spawn(&cluster.nodes.pages_line());
            }
        }
        *round += 1;
    }
}

/// Verifies: [EXTENSION] RULES.md D3100 to D3109. Six processes make a
/// cluster over mutual TLS: three log nodes, a page node keeping ranges 1
/// and 2, and a compute node writing each, so each transaction commits on
/// two compute nodes. Bank and list-append histories of transactions over
/// both ranges run while range 1's compute node is killed and replaced by
/// one in a new directory, a log node is killed and started again, the
/// page node is killed and started again from its store, and range 1's
/// compute node is cut off from the log and page nodes and joined again. Outcomes a kill
/// left unknown are allowed; the checker finds nothing SERIALIZABLE
/// excludes, the bank's total holds, and transactions commit throughout.
/// Each compute node writes the range its command line names, as RULES.md
/// D3602 sets every CLUSTER setting before the node opens; regression test
/// (R-TEST-7), as range 2's writer wrote range 1 when CLUSTER.RANGES was
/// set after.
#[test]
fn a_cluster_of_processes_stays_serializable_through_kills() {
    let mut cluster = Cluster::start();
    let mut round = 0u32;
    let first = cluster.client(0);
    cluster.ready();
    cluster.prepares(&first);
    cluster.writes_each_range(&first, "first");
    for (n, workload) in [Workload::Bank { accounts: 6, each: 100 }, Workload::ListAppend { keys: 6 }].into_iter().enumerate() {
        // The faults of the workload before may have left range 1's
        // compute node new and starting.
        cluster.ready();
        let ranges = cluster.client(u64::try_from(n).unwrap() + 1);
        cluster.writes_each_range(&ranges, &format!("workload {n}"));
        let mut store = RangesStore::new(Arc::clone(&ranges), &workload, false);
        let spec = Spec {
            workload: workload.clone(),
            sessions: 3,
            txns: 500,
            writers: Level::Serializable,
            readers: Level::Serializable,
            rollbacks: 30,
        };
        let stop = AtomicBool::new(false);
        let history = std::thread::scope(|scope| {
            let faulting = scope.spawn(|| faults(&mut cluster, &stop, &mut round));
            let history = run(&mut store, &spec, 7);
            stop.store(true, Ordering::Release);
            faulting.join().unwrap();
            history
        });
        let checked = check(&history);
        assert_eq!(checked.forbidden.len(), 0, "{workload:?}:\n{}", checked.report());
        assert!(checked.committed > 20, "{workload:?}: {} committed", checked.committed);
    }
}
