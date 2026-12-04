//! A page node and a compute node over the log service in the simulator
//! (RULES.md D3105, D3106, D3107). The group of three log members is the
//! simulator's, each the real driver over the real relay, meeting lost
//! frames, partitions, crashes and failing disks as its moments pass on a
//! thread of their own. The nodes are the real ones, asking the members
//! through the real wire and the real handler, each request or answer
//! lost as the run's seed says, and a sync answered once it is committed
//! or its wait is spent, as a log node's listener answers it. The compute
//! node asks the page node in place, its requests lost alike.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::service::{Answer, LogMember, Request};
use turborel_replication::{Consensus, Member, Recovered, ReplicaId, Vr, VrOptions};
use turborel_test_support::database::rows;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::{Plan, Relays, Rng, Runner, plans};

use super::super::client::LogClient;
use super::super::compute::{ComputeConfig, ComputeNode};
use super::super::pages::{PageNode, PagesConfig};
use super::configured;
use crate::replication::Ask;
use crate::settings::REPLICATION_TLS;

/// Per mille of requests lost, and of answers.
const LOST: u32 = 20;
/// The tick of the nodes.
const TICK: Duration = Duration::from_millis(10);
/// The real time between two of the simulator's moments.
const MOMENT: Duration = Duration::from_micros(400);

/// The simulator's run, shared by its thread and the nodes' requests.
struct Sim {
    runner: Mutex<Runner<Relays>>,
    rng: Mutex<Rng>,
    stopping: AtomicBool,
}

/// An error of a request or answer lost.
fn lost(what: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[TOOL] {what}")).with_state(SqlState::CONNECTION_FAILURE)
}

impl Sim {
    /// Whether the next request or answer is lost.
    fn loses(&self) -> bool {
        self.rng.lock().unwrap_or_else(PoisonError::into_inner).chance(LOST)
    }

    /// Moves the world on a moment at a time until it is over or stopped.
    fn run(&self) -> std::result::Result<(), String> {
        while !self.stopping.load(Ordering::Acquire) {
            {
                let mut runner = self.runner.lock().unwrap_or_else(PoisonError::into_inner);
                if runner.world().over() {
                    return Ok(());
                }
                runner.moment()?;
            }
            std::thread::sleep(MOMENT);
        }
        Ok(())
    }

    /// Whether the faults have stopped.
    fn calm(&self) -> bool {
        self.runner.lock().unwrap_or_else(PoisonError::into_inner).world().calm()
    }
}

/// Member `index` of the simulator's group, asked in place.
struct SimMember {
    sim: Arc<Sim>,
    index: usize,
    address: String,
}

impl SimMember {
    /// The member's answer to `request` through the wire, asked once.
    fn once(&self, request: &Request) -> Result<Answer> {
        if self.sim.loses() {
            return Err(lost("the request was lost"));
        }
        let decoded = Request::decode(&request.encode()?)?;
        let answer = {
            let runner = self.sim.runner.lock().unwrap_or_else(PoisonError::into_inner);
            let (Some(driver), Some(relay)) = (runner.driver(self.index), runner.host.relay(self.index)) else {
                return Err(lost("the member is down"));
            };
            LogMember::over(decoded.group(), driver, relay).handle(&decoded, false)
        };
        if self.sim.loses() {
            return Err(lost("the answer was lost"));
        }
        Answer::decode(&answer.encode()?)
    }
}

impl Ask for SimMember {
    fn ask(&self, request: &Request) -> Result<Answer> {
        let deadline = Instant::now().checked_add(TICK.saturating_mul(100)).unwrap_or_else(Instant::now);
        loop {
            let answer = self.once(request)?;
            let (Request::Sync { through, .. }, Answer::Synced(at)) = (request, &answer) else { return Ok(answer) };
            if at >= through || Instant::now() >= deadline {
                return Ok(answer);
            }
            std::thread::sleep(TICK);
        }
    }
    fn address(&self) -> &str {
        &self.address
    }
}

/// The page node, asked in place.
struct Pages {
    sim: Arc<Sim>,
    node: Arc<PageNode>,
}

impl Ask for Pages {
    fn ask(&self, request: &Request) -> Result<Answer> {
        if self.sim.loses() {
            return Err(lost("the request was lost"));
        }
        Ok(self.node.answer(request))
    }
    fn address(&self) -> &'static str {
        "pages"
    }
}

/// A member's consensus, as the simulator makes it: VR with quick ticks.
fn make_vr(members: &[Member], me: ReplicaId, recovered: Option<Recovered>) -> Box<dyn Consensus> {
    let options = VrOptions { heartbeat_ticks: 2, view_timeout_ticks: 10, resend_records: 8, lease_ticks: 5 };
    Box::new(match recovered {
        None => Vr::new(members, me, options).unwrap(),
        Some(recovered) => Vr::restart(members, me, options, recovered, turborel_replication::nonce()).unwrap(),
    })
}

/// A client of range 1 asking the simulator's members.
fn client(sim: &Arc<Sim>) -> Arc<LogClient> {
    let member = |index: usize| -> Arc<dyn Ask> { Arc::new(SimMember { sim: Arc::clone(sim), index, address: format!("log{index}") }) };
    let nodes: BTreeMap<u32, Arc<dyn Ask>> = (1..=3_u32).zip(0..3_usize).map(|(id, i)| (id, member(i))).collect();
    Arc::new(LogClient::over(1, nodes, (TICK.saturating_mul(100), TICK)))
}

/// A plan of three members whose faults last long enough for the nodes to
/// meet them, and whose calm lasts long enough for them to converge.
fn plan() -> Plan {
    let mut plan = plans::three();
    (plan.faulty, plan.calm) = (8_000, 60_000);
    plan
}

/// The rows a run commits at least, faults or not.
const ENOUGH: usize = 21;

/// Commits rows to `db` while the faults last, and on past them until
/// enough are committed or a minute is spent, giving those committed. A
/// commit refused or in doubt is no row committed, as a client is told,
/// and the next is tried after a tick, as the compute node claims its
/// range again and serves on.
fn write(db: &Database, sim: &Sim) -> Vec<u64> {
    let mut committed = Vec::new();
    let mut next = 0_u64;
    let mut calm = None;
    while !sim.calm() || (committed.len() < ENOUGH && calm.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(60)) {
        next = next.checked_add(1).unwrap();
        let s = db.session("APP");
        if s.run(&format!("INSERT INTO T VALUES ({next})")).and_then(|_| s.commit()).is_ok() {
            committed.push(next);
        }
        drop(s.rollback());
        std::thread::sleep(TICK);
    }
    committed
}

/// Whether `done` comes true within a minute.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(60) {
        if done() {
            return true;
        }
        std::thread::sleep(TICK);
    }
    false
}

/// The rows of T in `db`, if it reads them.
fn held(db: &Database) -> Option<Vec<u64>> {
    holding(db).ok()
}

/// The keys `db` holds, in order, or why they cannot be read.
fn holding(db: &Database) -> std::result::Result<Vec<u64>, String> {
    let read = rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").map_err(|e| format!("{e:?}"))?;
    Ok(read.iter().filter_map(|k| k.trim().parse().ok()).collect())
}

/// What `db` lacks of `committed`, or why it cannot be read, for a test
/// that fails.
fn lacking(db: &Database, committed: &[u64]) -> String {
    match holding(db) {
        Ok(rows) => format!("it lacks {:?}", committed.iter().filter(|k| !rows.contains(k)).collect::<Vec<_>>()),
        Err(why) => format!("it cannot be read: {why}"),
    }
}

/// Starts a page node keeping range 1 in `store`, over `sim`.
fn page_node(sim: &Arc<Sim>, store: &Arc<dyn BackupTarget>) -> Arc<PageNode> {
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    let config = PagesConfig {
        listen: String::new(),
        ranges: vec![1],
        log_nodes: BTreeMap::new(),
        tick: TICK,
        keep_seconds: 3600,
        cache_bytes: 16 << 20,
    };
    let clients = BTreeMap::from([(1_u64, client(sim))]);
    Arc::new(PageNode::start_over(&db, Arc::clone(store), config, clients).unwrap())
}

/// Starts a compute node writing range 1 over `sim` and `pages`.
fn compute_node(sim: &Arc<Sim>, pages: &Arc<PageNode>) -> (ComputeNode, Database) {
    let db = configured(&[(REPLICATION_TLS, "OFF")]);
    let config = ComputeConfig {
        range: 1,
        log_nodes: BTreeMap::new(),
        page_nodes: Vec::new(),
        address: "compute1:7400".into(),
        tick: TICK,
        log_wait: TICK.saturating_mul(100),
        patience: Duration::from_secs(60),
        cache_bytes: 16 << 20,
    };
    let asked: Arc<dyn Ask> = Arc::new(Pages { sim: Arc::clone(sim), node: Arc::clone(pages) });
    (ComputeNode::start_over(&db, &config, (client(sim), vec![asked])).unwrap(), db)
}

/// Verifies: [EXTENSION] RULES.md D3105, D3106, D3107. Over a log group
/// of the simulator under faults, a page node follows range 1 and a
/// compute node writes it, each through requests and answers lost. Every
/// row whose commit was answered is held by the compute node once the
/// faults stop, and by the page node, which follows it. A second compute
/// node, started in the first's place, fences it and holds every row.
#[test]
fn page_and_compute_nodes_converge_over_a_simulated_log() {
    let make: Make = Arc::new(make_vr);
    let runner = Runner::plugged(7, plan(), (&make, Relays::default()), None).unwrap();
    let sim = Arc::new(Sim { runner: Mutex::new(runner), rng: Mutex::new(Rng::new(7)), stopping: AtomicBool::new(false) });
    let moving = Arc::clone(&sim);
    let world = std::thread::spawn(move || moving.run());
    let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("store"));
    let pages = page_node(&sim, &store);
    assert!(eventually(|| pages.replayed(1).is_some()), "the page node opens range 1: {:?}", pages.failure(1));
    let (first, db) = compute_node(&sim, &pages);
    // A schema in doubt may have committed, so it is asked again until
    // it is made or found made.
    let made = || db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K BIGINT PRIMARY KEY)").is_ok() || holding(&db).is_ok();
    assert!(eventually(made), "the schema is made");
    let committed = write(&db, &sim);
    assert!(committed.len() >= ENOUGH, "{} rows committed", committed.len());
    let holds_all = |node: &Database| held(node).is_some_and(|rows| committed.iter().all(|k| rows.contains(k)));
    assert!(eventually(|| holds_all(&db)), "the compute node holds every row committed: {}", lacking(&db, &committed));
    assert!(eventually(|| pages.database(1).is_some_and(|p| held(&p) == held(&db))), "the page node follows");
    let (second, again) = compute_node(&sim, &pages);
    assert!(second.epoch() > first.epoch());
    assert!(eventually(|| holds_all(&again)), "the second compute node holds every row committed: {}", lacking(&again, &committed));
    first.stop();
    second.stop();
    pages.stop();
    sim.stopping.store(true, Ordering::Release);
    world.join().unwrap().unwrap();
}
