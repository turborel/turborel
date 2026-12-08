//! The program as the nodes of a cluster, each a process of its own
//! (RULES.md D3100 to D3109, D3792). Three log nodes, a page node keeping
//! ranges 1 and 2, and a compute node writing each range link over mutual
//! TLS. Clients of the ranges run transactions on range 1's writer while
//! nodes are killed outright and started again: a compute node, which
//! another started in a new directory replaces with no data moved, a log
//! node, and the page node; and while range 1's compute node is cut off
//! from every log and page node and joined again. The history checker
//! finds nothing SERIALIZABLE excludes, and the bank's total holds. A
//! client sent to its range's writer by any node is in
//! `cluster/routed.rs`, and a range dropped and named again in
//! `cluster/dropped.rs`. A follower and a standby given the database's
//! settings at start are in `cluster/followed.rs`.

mod bounded;
mod dropped;
mod followed;
mod links;
mod routed;

use std::fmt::Write as _;
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use turborel_client::connection::Trust;
use turborel_client::ranges::{Open, RangeError, Ranges, SCHEMA_DEFAULT};
use turborel_client::target::{Target, connect_to};
use turborel_test_support::Scratch;
use turborel_test_support::history::workloads::{Spec, Workload};
use turborel_test_support::history::{Level, check, run};
use turborel_test_support::ranges::RangesStore;
use turborel_test_support::tls::{Pki, pki};

use bounded::{Bounded, HISTORY_WITHIN};
use links::Link;

/// How long a node is given to start and serve.
const PATIENCE: Duration = Duration::from_secs(60);

/// How long a test waits for a node's answer to each read or write of a
/// connection. A node killed may leave a read with no end on some systems,
/// so no wait of a test on a node is without a limit.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// `stream`, each read and write of it bounded by `ANSWER_WITHIN`.
fn answered(stream: TcpStream) -> TcpStream {
    stream.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
    stream.set_write_timeout(Some(ANSWER_WITHIN)).unwrap();
    stream
}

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

    /// A client of the cluster's ranges, its transactions run on range
    /// 1's compute node, whichever process serves at its port. A connection
    /// refused is tried again for up to `PATIENCE`, as a client's connect
    /// timeout would, so the transactions wait out a node killed rather
    /// than fail at once until it is back.
    fn client(&self) -> Arc<Ranges> {
        let port = self.nodes.ports.compute[0];
        let open: Open = Arc::new(move || {
            let target = Target::Tcp(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
            let began = Instant::now();
            let mut connection = loop {
                match connect_to(&target, "X", &mut Trust) {
                    Ok(connection) => break connection,
                    Err(refused) if began.elapsed() >= PATIENCE => return Err(refused),
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            };
            connection.set_read_timeout(Some(ANSWER_WITHIN))?;
            Ok(connection)
        });
        Arc::new(Ranges::new(open, SCHEMA_DEFAULT))
    }

    /// Kills `child` outright, and waits for it.
    fn kill(child: &mut Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Commits a write of two keys through `ranges`, run again as a client
    /// is told to, and reads it back, or fails telling every node's
    /// diagnostics. The write is the same each try, so one whose outcome
    /// was unknown is safe to run again.
    fn writes(&self, ranges: &Arc<Ranges>, value: &str) {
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
        assert!(eventually(commits) && last.is_none(), "the write commits: {last:?}\n{}", self.told());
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
        assert!(eventually(holds), "the write is read back: {read:?}\n{}", self.told());
    }

    /// Makes the ranges client's table through `ranges`, asked again as a
    /// client is told to, as making it is done once whatever the tries.
    fn prepares(&self, ranges: &Ranges) {
        let mut last = None;
        let made = || {
            let outcome = ranges.prepare();
            let again = outcome.as_ref().is_err_and(told_again);
            last = outcome.err();
            last.is_none() || !again
        };
        assert!(eventually(made) && last.is_none(), "the table is made: {last:?}\n{}", self.told());
    }

    /// Waits for each range's compute node now to say it listens for
    /// clients. A compute node listens only once its range takes writes
    /// (RULES.md D3111).
    fn ready(&self) {
        assert!(eventually(|| self.serving.iter().all(|name| self.listening(name))), "every compute node listens:\n{}", self.told());
    }

    /// Whether the node kept in the directory `name` says it listens for
    /// clients.
    fn listening(&self, name: &str) -> bool {
        let told = std::fs::read_to_string(self.nodes.scratch.path(&format!("{name}.log.err"))).unwrap_or_default();
        told.contains("turboreld: listening at")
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

/// Whether a client is told to run a transaction that failed so again:
/// one refused for a conflict (SQLSTATE 40001), one whose outcome is
/// unknown, one refused while a range's compute node claims it again
/// (SQLSTATE class 25), as the operator's guide says, and one whose
/// connection was lost or refused before its commit was asked (class 08),
/// which a node killed leaves rolled back.
fn told_again(e: &RangeError) -> bool {
    match e {
        RangeError::Conflict(_) | RangeError::Unknown(_) => true,
        RangeError::Failed(failure) => failure.sqlstate.starts_with("25") || failure.sqlstate.starts_with("08"),
    }
}

/// Whether `done` comes true within `PATIENCE`.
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
/// compute node cut off from every log and page node and joined again. A
/// compute node started in place of one killed is waited for until it
/// listens, so the next fault comes once it serves, as it may start slowly.
/// One that does not listen within `PATIENCE` sets `halted`, which cuts the
/// history short, and is told.
///
/// # Errors
///
/// The step that did not end, with every node's diagnostics.
fn faults(cluster: &mut Cluster, (stop, halted): (&AtomicBool, &AtomicBool), round: &mut u32) -> Result<(), String> {
    let pause = Duration::from_millis(800);
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(pause);
        match *round % 4 {
            0 => {
                Cluster::kill(&mut cluster.compute[0]);
                cluster.serving[0] = format!("compute1-{round}");
                cluster.compute[0] = spawn(&cluster.nodes.compute_line(1, &cluster.serving[0]));
                if !eventually(|| stop.load(Ordering::Acquire) || cluster.listening(&cluster.serving[0])) {
                    halted.store(true, Ordering::Release);
                    return Err(format!("range 1's compute node {} never listened:\n{}", cluster.serving[0], cluster.told()));
                }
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
    Ok(())
}

/// Verifies: [EXTENSION] RULES.md D3100 to D3109, D3792. Six processes
/// make a cluster over mutual TLS: three log nodes, a page node keeping
/// ranges 1 and 2, and a compute node writing each. Bank and list-append
/// histories of the ranges client's transactions on range 1's writer run
/// while range 1's compute node is killed and replaced by one in a new
/// directory, a log node is killed and started again, the page node is
/// killed and started again from its store, and range 1's compute node is
/// cut off from the log and page nodes and joined again. Outcomes a kill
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
    let first = cluster.client();
    cluster.ready();
    cluster.prepares(&first);
    cluster.writes(&first, "first");
    for (n, workload) in [Workload::Bank { accounts: 6, each: 100 }, Workload::ListAppend { keys: 6 }].into_iter().enumerate() {
        // The faults of the workload before may have left range 1's
        // compute node new and starting.
        cluster.ready();
        let ranges = cluster.client();
        cluster.writes(&ranges, &format!("workload {n}"));
        let halted = AtomicBool::new(false);
        let mut store = Bounded::new(RangesStore::new(Arc::clone(&ranges), &workload, false), &halted);
        let spec = Spec {
            workload: workload.clone(),
            sessions: 3,
            txns: 500,
            writers: Level::Serializable,
            readers: Level::Serializable,
            rollbacks: 30,
        };
        let stop = AtomicBool::new(false);
        let (history, faulted) = std::thread::scope(|scope| {
            let faulting = scope.spawn(|| faults(&mut cluster, (&stop, &halted), &mut round));
            let history = run(&mut store, &spec, 7);
            stop.store(true, Ordering::Release);
            (history, faulting.join().unwrap())
        });
        if let Err(stuck) = faulted {
            panic!("{workload:?}: the faults stopped: {stuck}");
        }
        assert!(!store.cut_short, "{workload:?}: the history ran past {HISTORY_WITHIN:?}:\n{}", cluster.told());
        let checked = check(&history);
        assert_eq!(checked.forbidden.len(), 0, "{workload:?}:\n{}", checked.report());
        assert!(checked.committed > 20, "{workload:?}: {} committed", checked.committed);
    }
}
