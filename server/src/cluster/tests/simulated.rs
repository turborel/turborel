//! A page node and a compute node over the log service in the simulator
//! (RULES.md D3105, D3106, D3107, D3113). The group of three log members
//! is the simulator's, each the real driver over the real relay, meeting
//! lost frames, partitions, crashes and failing disks as its moments pass.
//! The nodes are the real ones, asking the members through the real wire
//! and the real handler, each request or answer lost as the run's seed
//! says, and a sync answered once it is committed or its wait is spent,
//! as a log node's listener answers it. The compute node asks the page
//! node in place, its requests lost alike.
//!
//! One thread runs it all. The nodes wait by the simulator's clock, whose
//! waits move the world on, and run no thread of their own: their steps,
//! and their databases' jobs, run at each turn in an order the seed
//! draws. So a run is the same each time its seed is, and a failure names
//! its seed. TURBOREL_SIM_SEEDS gives the seeds, as a count from 0 or a
//! range `from..to`.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use turborel::backup::{BackupTarget, MemoryTarget};
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::threads::JobPolicy;
use turborel_replication::service::{Answer, LogMember, Request};
use turborel_replication::{Consensus, Member, Recovered, ReplicaId, Vr, VrOptions};
use turborel_test_support::database::rows;
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::{Plan, Relays, Rng, Runner, plans};

use super::super::client::LogClient;
use super::super::clock::Clock;
use super::super::compute::{ComputeConfig, ComputeNode};
use super::super::pages::{PageNode, PagesConfig};
use super::super::pages_target::PagesTarget;
use super::configured;
use crate::replication::Ask;
use crate::settings::REPLICATION_TLS;

/// Per mille of requests lost, and of answers.
const LOST: u32 = 20;
/// The tick of the nodes.
const TICK: Duration = Duration::from_millis(10);
/// The simulated time of one of the simulator's moments.
const MOMENT: Duration = Duration::from_micros(400);
/// The turns a wait for the nodes to converge takes at most, a minute.
const PATIENCE: u32 = 6_000;
/// The rows a run commits at least, faults or not.
const ENOUGH: usize = 21;
/// The seeds run unless TURBOREL_SIM_SEEDS says.
const SEEDS: std::ops::Range<u64> = 0..3;

/// The simulator's run, the clock the nodes wait by.
struct Sim {
    runner: Mutex<Runner<Relays>>,
    rng: Mutex<Rng>,
    /// The moments passed.
    moments: AtomicU64,
    /// The first violation the world found.
    violation: Mutex<Option<String>>,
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

    /// A number below `bound` the seed draws.
    fn draw(&self, bound: u64) -> u64 {
        self.rng.lock().unwrap_or_else(PoisonError::into_inner).below(bound)
    }

    /// Moves the world on a moment, unless it is over.
    fn moment(&self) {
        self.moments.fetch_add(1, Ordering::Relaxed);
        let mut runner = self.runner.lock().unwrap_or_else(PoisonError::into_inner);
        if runner.world().over() {
            return;
        }
        if let Err(violation) = runner.moment() {
            self.violation.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(violation);
        }
    }

    /// Whether the faults have stopped.
    fn calm(&self) -> bool {
        self.runner.lock().unwrap_or_else(PoisonError::into_inner).world().calm()
    }
}

impl Clock for Sim {
    fn now(&self) -> Duration {
        MOMENT.saturating_mul(u32::try_from(self.moments.load(Ordering::Relaxed)).unwrap_or(u32::MAX))
    }
    fn sleep(&self, time: Duration) {
        let count = time.as_micros().checked_div(MOMENT.as_micros()).unwrap_or(0).max(1);
        for _ in 0..count {
            self.moment();
        }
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
    /// Asked once, a sync held as a member holds it: answered once it is
    /// committed or a hundred ticks of the simulator passed.
    fn ask(&self, request: &Request) -> Result<Answer> {
        let began = self.sim.now();
        loop {
            let answer = self.once(request)?;
            let (Request::Sync { through, .. }, Answer::Synced(at)) = (request, &answer) else { return Ok(answer) };
            if at >= through || self.sim.now().saturating_sub(began) >= TICK.saturating_mul(100) {
                return Ok(answer);
            }
            self.sim.sleep(TICK);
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

/// A client of range 1 asking the simulator's members, waiting by its
/// clock.
fn client(sim: &Arc<Sim>) -> Arc<LogClient> {
    let member = |index: usize| -> Arc<dyn Ask> { Arc::new(SimMember { sim: Arc::clone(sim), index, address: format!("log{index}") }) };
    let nodes: BTreeMap<u32, Arc<dyn Ask>> = (1..=3_u32).zip(0..3_usize).map(|(id, i)| (id, member(i))).collect();
    let clock: Arc<dyn Clock> = Arc::<Sim>::clone(sim);
    Arc::new(LogClient::over(1, nodes, (TICK.saturating_mul(100), TICK)).timed(clock))
}

/// A plan of three members whose faults last long enough for the nodes to
/// meet them, and whose calm lasts long enough for them to converge.
fn plan() -> Plan {
    let mut plan = plans::three();
    (plan.faulty, plan.calm) = (8_000, 60_000);
    plan
}

/// The run of a seed: the simulator, the page node and the compute nodes
/// started, each with its database.
struct Run {
    sim: Arc<Sim>,
    pages: Arc<PageNode>,
    /// The database the page node tells its failures through.
    told: Database,
    computes: Vec<(ComputeNode, Database)>,
}

impl Run {
    /// A run of `seed`, its page node started.
    fn new(seed: u64) -> Run {
        let make: Make = Arc::new(make_vr);
        let runner = Runner::plugged(seed, plan(), (&make, Relays::default()), None).unwrap();
        let sim = Arc::new(Sim {
            runner: Mutex::new(runner),
            rng: Mutex::new(Rng::new(seed)),
            moments: AtomicU64::new(0),
            violation: Mutex::default(),
        });
        let store: Arc<dyn BackupTarget> = Arc::new(MemoryTarget::new("store"));
        let config = PagesConfig {
            listen: String::new(),
            ranges: vec![1],
            log_nodes: BTreeMap::new(),
            tick: TICK,
            log_wait: Duration::from_secs(10),
            keep_seconds: 3600,
            cache_bytes: 16 << 20,
            request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
            seed: None,
            records: None,
        };
        let pages = Arc::new(PageNode::stepped(store, config, BTreeMap::from([(1_u64, client(&sim))])));
        Run { sim, pages, told: configured(&[(REPLICATION_TLS, "OFF")]), computes: Vec::new() }
    }

    /// A tick of the world, then each node's step and each database's jobs,
    /// from a first the seed draws. A job that fails is told as an event,
    /// and its database goes on as it would.
    fn turn(&self) {
        self.sim.sleep(TICK);
        let first = self.sim.draw(4);
        for at in 0..4_u64 {
            match first.saturating_add(at).checked_rem(4).unwrap_or(0) {
                0 => self.pages.step(&self.told),
                1 => drop(self.pages.run_due()),
                2 => {
                    for (node, _) in &self.computes {
                        // A node that stopped stays as it stopped.
                        let _goes = node.step();
                    }
                }
                _ => self.computes.iter().for_each(|(_, db)| drop(db.run_due())),
            }
        }
    }

    /// Whether `done` comes true within a minute of turns.
    fn eventually(&self, mut done: impl FnMut() -> bool) -> bool {
        for _ in 0..PATIENCE {
            if done() {
                return true;
            }
            self.turn();
        }
        done()
    }

    /// Starts a compute node writing range 1 once the page node keeps a
    /// checkpoint of it, and gives its database.
    fn compute_node(&mut self) -> Database {
        self.compute_node_at("compute1:7400")
    }

    /// Starts a compute node as `compute_node` does, taking clients at
    /// `address`.
    fn compute_node_at(&mut self, address: &str) -> Database {
        let asked: Arc<dyn Ask> = Arc::new(Pages { sim: Arc::clone(&self.sim), node: Arc::clone(&self.pages) });
        let pinned = self.eventually(|| PagesTarget::pin(1, std::slice::from_ref(&asked)).is_ok());
        assert!(pinned, "the page node keeps a checkpoint: {:?}", self.pages.failure(1));
        let db = configured(&[(REPLICATION_TLS, "OFF")]);
        db.set_job_policy(JobPolicy::Manual).unwrap();
        let config = ComputeConfig {
            range: 1,
            log_nodes: BTreeMap::new(),
            page_nodes: Vec::new(),
            address: address.into(),
            link: String::new(),
            tick: TICK,
            log_wait: TICK.saturating_mul(100),
            patience: Duration::from_secs(60),
            cache_bytes: 16 << 20,
            request_bytes: crate::settings::cluster::DEFAULT_REQUEST_BYTES,
        };
        let clock: Arc<dyn Clock> = Arc::<Sim>::clone(&self.sim);
        let node = ComputeNode::stepped(&db, &config, (client(&self.sim), vec![asked]), &clock).unwrap();
        self.computes.push((node, db.clone()));
        db
    }

    /// Commits rows to `db` while the faults last, and on past them until
    /// enough are committed or a minute of turns is spent, giving those
    /// committed. A commit refused or in doubt is no row committed, as a
    /// client is told, and the next is tried a turn later, as the compute
    /// node claims its range again and serves on. The last refusal comes
    /// with them.
    fn write(&self, db: &Database) -> (Vec<u64>, String) {
        let (mut committed, mut next, mut calm, mut last) = (Vec::new(), 0_u64, 0_u32, String::new());
        while !self.sim.calm() || (committed.len() < ENOUGH && calm < PATIENCE) {
            calm = calm.saturating_add(u32::from(self.sim.calm()));
            next = next.checked_add(1).unwrap();
            let s = db.session("APP");
            match s.run(&format!("INSERT INTO T VALUES ({next})")).and_then(|_| s.commit()) {
                Ok(()) => committed.push(next),
                Err(e) => last = e.to_string(),
            }
            drop(s.rollback());
            self.turn();
        }
        (committed, last)
    }
}

/// The keys `db` holds, in order, or why they cannot be read.
fn holding(db: &Database) -> std::result::Result<Vec<u64>, String> {
    let read = rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").map_err(|e| format!("{e:?}"))?;
    Ok(read.iter().filter_map(|k| k.trim().parse().ok()).collect())
}

/// Whether `db` holds every row of `committed`.
fn holds_all(db: &Database, committed: &[u64]) -> bool {
    holding(db).is_ok_and(|rows| committed.iter().all(|k| rows.contains(k)))
}

/// What `db` lacks of `committed`, or why it cannot be read.
fn lacks(db: &Database, committed: &[u64]) -> String {
    match holding(db) {
        Ok(rows) => format!("{:?}", committed.iter().filter(|k| !rows.contains(k)).collect::<Vec<_>>()),
        Err(why) => format!("unread: {why}"),
    }
}

/// What `db` lacks of `committed`, what the page node lacks, and whether
/// a writer started now reads the rows `db` lacks from the log, for a test
/// that fails. A row the new writer reads is in the log's committed prefix
/// and was lost applying or reading it. One it lacks too never reached the
/// committed log, so its commit was answered wrongly.
fn lacking(run: &mut Run, db: &Database, committed: &[u64]) -> String {
    let pages = run.pages.database(1).map_or_else(|| "unopened".to_string(), |p| lacks(&p, committed));
    let lost = lacks(db, committed);
    let fresh = run.compute_node();
    let log = if run.eventually(|| holds_all(&fresh, committed)) {
        "a writer started now reads every row from the log, so they were lost applying or reading it".to_string()
    } else {
        format!("a writer started now lacks {} too, so the log never committed them", lacks(&fresh, committed))
    };
    format!("it lacks {lost}, the page node lacks {pages}; {log}")
}

/// How the page node's rows differ from those `db` holds, for a test that
/// fails.
fn apart(run: &Run, db: &Database) -> String {
    let Some(page) = run.pages.database(1) else { return "the page node keeps no range 1".to_string() };
    match (holding(&page), holding(db)) {
        (Ok(theirs), Ok(ours)) => {
            let only_page: Vec<_> = theirs.iter().filter(|k| !ours.contains(k)).collect();
            let only_compute: Vec<_> = ours.iter().filter(|k| !theirs.contains(k)).collect();
            format!("only the page node holds {only_page:?}, only the compute node holds {only_compute:?}")
        }
        (theirs, ours) => format!("the page node reads {theirs:?}, the compute node {ours:?}"),
    }
}

/// The run of `seed`, as the test's documentation tells, giving the rows
/// committed and the moments the run took, which a run of the same seed
/// gives alike.
fn converge(seed: u64) -> (Vec<u64>, u64) {
    let mut run = Run::new(seed);
    assert!(run.eventually(|| run.pages.replayed(1).is_some()), "the page node opens range 1: {:?}", run.pages.failure(1));
    let db = run.compute_node();
    // A schema in doubt may have committed, so it is asked again until it
    // is made or found made.
    let made = || db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K BIGINT PRIMARY KEY)").is_ok() || holding(&db).is_ok();
    assert!(run.eventually(made), "the schema is made");
    let (committed, last) = run.write(&db);
    assert!(committed.len() >= ENOUGH, "{} rows committed, the last refused so: {last}", committed.len());
    assert!(
        run.eventually(|| holds_all(&db, &committed)),
        "the compute node holds every row committed: {}",
        lacking(&mut run, &db, &committed)
    );
    let follows = |compute: &Database| run.pages.database(1).is_some_and(|p| holding(&p).ok() == holding(compute).ok());
    assert!(run.eventually(|| follows(&db)), "the page node follows: {}", apart(&run, &db));
    let first = run.computes.first().map(|(node, _)| node.epoch()).unwrap();
    let again = run.compute_node();
    assert!(run.computes.last().map(|(node, _)| node.epoch()).unwrap() > first);
    let all = run.eventually(|| holds_all(&again, &committed));
    assert!(all, "the second compute node holds every row committed: {}", lacking(&mut run, &again, &committed));
    let violation = run.sim.violation.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(violation, None, "the log group stays safe");
    for (node, _) in &run.computes {
        node.stop();
    }
    run.pages.stop();
    (committed, run.sim.moments.load(Ordering::Relaxed))
}

/// The seeds TURBOREL_SIM_SEEDS gives, as a count from 0 or a range
/// `from..to`, or `SEEDS`.
fn seeds() -> std::ops::Range<u64> {
    let given = std::env::var("TURBOREL_SIM_SEEDS").unwrap_or_default();
    match given.split_once("..") {
        Some((from, to)) => from.trim().parse().unwrap_or(SEEDS.start)..to.trim().parse().unwrap_or(SEEDS.end),
        None => given.trim().parse().map_or(SEEDS, |count| 0..count),
    }
}

/// Verifies: [EXTENSION] RULES.md D3105, D3106, D3107, D3113. Over a log
/// group of the simulator under faults, a page node follows range 1 and a
/// compute node writes it, each through requests and answers lost. Every
/// row whose commit was answered is held by the compute node once the
/// faults stop, and by the page node, which follows it. A second compute
/// node, started in the first's place, fences it and holds every row. A
/// seed run again runs alike, committing the same rows in as many moments,
/// and a seed that fails is named.
#[test]
fn page_and_compute_nodes_converge_over_a_simulated_log() {
    let seeds = seeds();
    let first = seeds.start;
    for seed in seeds {
        let outcome = catch_unwind(AssertUnwindSafe(|| converge(seed)));
        let Ok(ran) = outcome else { panic!("seed {seed} fails; run it alone with TURBOREL_SIM_SEEDS={seed}..{}", seed.saturating_add(1)) };
        if seed == first {
            assert_eq!(converge(seed), ran, "seed {seed} run again runs alike");
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D3115. The run of seed 12, where the
/// answer to a commit record's append is lost after the primary took it,
/// leaves the page node and the compute node holding the same rows.
/// Regression test (R-TEST-7): the append was told failed and the compute
/// node rolled the transaction back, while the page node committed it.
#[test]
fn an_append_whose_answer_was_lost_leaves_no_node_apart() {
    converge(12_u64);
}

/// Verifies: [EXTENSION] RULES.md D3116. The run of seed 207, where a
/// compute node's try to serve again fails after its database was
/// reopened, has the node serve again and commit enough rows. Regression
/// test (R-TEST-7): the database stood following, reporting no failed
/// log, and the node never tried again.
#[test]
fn a_writer_whose_try_to_serve_again_failed_serves_at_its_next_watch() {
    converge(207_u64);
}

/// Verifies: [EXTENSION] RULES.md D3115. The run of seed 31, where the
/// claim fencing an append whose answer was lost is first answered in
/// doubt, settles the append by claiming again, and leaves the page node
/// and the compute node holding the same rows. Regression test
/// (R-TEST-7): the append was told failed after one try at the fence.
#[test]
fn an_append_whose_fence_was_in_doubt_is_settled_by_asking_again() {
    converge(31_u64);
}

/// Verifies: [EXTENSION] RULES.md D3115. The run of seed 650, where a
/// member whose journal write failed answers an append failed though the
/// record stands, settles the append, so its schema is made once and the
/// writer serves on. Regression test (R-TEST-7): the append was told
/// failed, the schema was made again, and the writer could never replay
/// the log.
#[test]
fn an_append_a_member_failed_part_way_is_made_once() {
    converge(650_u64);
}

/// Verifies: [EXTENSION] RULES.md D3116. The run of seed 761, where a log
/// node behind the group tells a compute node serving again of no claim,
/// has the node ask again and serve. Regression test (R-TEST-7): the node
/// took the status for another writer's claim and stopped for good.
#[test]
fn a_writer_told_of_no_claim_by_a_node_behind_serves_again() {
    converge(761_u64);
}

mod refused;
