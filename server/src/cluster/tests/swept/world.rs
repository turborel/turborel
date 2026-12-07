//! The simulator's three log groups, one for each range, and the clock
//! the nodes wait by (RULES.md D3113, D4231). Each group is three members
//! of the simulator, each the real driver over the real relay, meeting
//! lost frames, partitions, crashes and hand-overs of the primacy as its
//! moments pass. A wait of a node moves every group on together. A node
//! asks a member through the real wire and the real handler, each
//! request or answer lost as the run's seed says, and nothing once the
//! node is killed.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_replication::service::{Answer, LogMember, Request};
use turborel_replication::{Consensus, Member, Recovered, ReplicaId, Vr, VrOptions};
use turborel_test_support::replication::Make;
use turborel_test_support::replication::sim::{Plan, Relays, Rng, Runner, plans};

use super::super::super::client::LogClient;
use super::super::super::clock::Clock;
use super::super::super::pages::PageNode;
use crate::replication::Ask;

/// Per mille of requests lost, and of answers.
const LOST: u32 = 20;
/// The tick of the nodes.
pub(super) const TICK: Duration = Duration::from_millis(10);
/// The simulated time of one of the simulator's moments.
const MOMENT: Duration = Duration::from_micros(400);
/// The ranges, each with a log group of its own.
pub(super) const RANGES: [u64; 3] = [1, 2, 3];
/// Per mille of moments at which a group's primary is asked to hand its
/// primacy to a member at random, as `plans::handing` asks it.
const HAND_OVER: u32 = 5;
/// The moments of faults a group meets, and the calm after, long enough
/// for the nodes to meet them and then converge.
const FAULTY_CALM: (u64, u64) = (20_000, 600_000);

/// The simulator's run, its log groups, the seed's draws, and the time.
pub(super) struct World {
    /// Each range's group, in the order of `RANGES`.
    groups: Vec<Mutex<Runner<Relays>>>,
    rng: Mutex<Rng>,
    /// The moments passed.
    moments: AtomicU64,
    /// The first violation a group found.
    violation: Mutex<Option<String>>,
    /// Whether requests and answers are lost, until the run settles.
    losing: AtomicBool,
}

/// An error of a request or answer lost, or of a node that is down.
pub(super) fn lost(what: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[TOOL] {what}")).with_state(SqlState::CONNECTION_FAILURE)
}

/// A member's consensus, as the simulator makes it, VR with quick ticks.
fn make_vr(members: &[Member], me: ReplicaId, recovered: Option<Recovered>) -> Box<dyn Consensus> {
    let options = VrOptions { heartbeat_ticks: 2, view_timeout_ticks: 10, resend_records: 8, lease_ticks: 5 };
    Box::new(match recovered {
        None => Vr::new(members, me, options).unwrap(),
        Some(recovered) => Vr::restart(members, me, options, recovered, turborel_replication::nonce()).unwrap(),
    })
}

/// A plan of three members whose primacy is handed over now and then,
/// through `plans::three`'s faults.
fn plan() -> Plan {
    let mut plan = plans::three();
    (plan.faulty, plan.calm) = FAULTY_CALM;
    plan.faults.hand_over = HAND_OVER;
    plan
}

impl World {
    /// The world of `seed`, each range's group drawn from a seed of its
    /// own the run's seed gives.
    pub(super) fn new(seed: u64) -> Arc<World> {
        let make: Make = Arc::new(make_vr);
        let mut rng = Rng::new(seed);
        let groups =
            RANGES.iter().map(|_| Mutex::new(Runner::plugged(rng.bits(), plan(), (&make, Relays::default()), None).unwrap())).collect();
        Arc::new(World {
            groups,
            rng: Mutex::new(rng),
            moments: AtomicU64::new(0),
            violation: Mutex::default(),
            losing: AtomicBool::new(true),
        })
    }

    /// Whether the next event of a chance of `per_mille` comes.
    pub(super) fn chance(&self, per_mille: u32) -> bool {
        self.rng.lock().unwrap_or_else(PoisonError::into_inner).chance(per_mille)
    }

    /// Whether a request or answer is lost, as the seed draws while the
    /// run has not settled.
    pub(super) fn loses(&self) -> bool {
        self.losing.load(Ordering::Acquire) && self.chance(LOST)
    }

    /// Loses no request or answer from now, as the run settles.
    pub(super) fn stop_losing(&self) {
        self.losing.store(false, Ordering::Release);
    }

    /// A number below `bound` the seed draws.
    pub(super) fn draw(&self, bound: u64) -> u64 {
        self.rng.lock().unwrap_or_else(PoisonError::into_inner).below(bound)
    }

    /// Moves every group on a moment, unless it is over.
    fn moment(&self) {
        self.moments.fetch_add(1, Ordering::Relaxed);
        for group in &self.groups {
            let mut runner = group.lock().unwrap_or_else(PoisonError::into_inner);
            if runner.world().over() {
                continue;
            }
            if let Err(violation) = runner.moment() {
                self.violation.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert(violation);
            }
        }
    }

    /// Whether every group's faults have stopped.
    pub(super) fn calm(&self) -> bool {
        self.groups.iter().all(|g| g.lock().unwrap_or_else(PoisonError::into_inner).world().calm())
    }

    /// The first violation a group found, if any.
    pub(super) fn violation(&self) -> Option<String> {
        self.violation.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Member `index` of `range`'s group's answer to `request`, if it is
    /// up.
    fn answer(&self, range: u64, index: usize, request: &Request) -> Option<Answer> {
        let at = RANGES.iter().position(|r| *r == range)?;
        let runner = self.groups.get(at)?.lock().unwrap_or_else(PoisonError::into_inner);
        let (driver, relay) = (runner.driver(index)?, runner.host.relay(index)?);
        Some(LogMember::over(request.group(), driver, relay).handle(request, false))
    }
}

impl Clock for World {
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

/// Member `index` of `range`'s group, asked in place by a node while it
/// is alive.
struct SimMember {
    world: Arc<World>,
    range: u64,
    index: usize,
    address: String,
    alive: Arc<AtomicBool>,
}

impl SimMember {
    /// The member's answer to `request` through the wire, asked once.
    fn once(&self, request: &Request) -> Result<Answer> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(lost("the node is killed"));
        }
        if self.world.loses() {
            return Err(lost("the request was lost"));
        }
        let decoded = Request::decode(&request.encode()?)?;
        let answer = self.world.answer(self.range, self.index, &decoded).ok_or_else(|| lost("the member is down"))?;
        if self.world.loses() || !self.alive.load(Ordering::Acquire) {
            return Err(lost("the answer was lost"));
        }
        Answer::decode(&answer.encode()?)
    }
}

impl Ask for SimMember {
    /// Asked once, a sync held as a member holds it, answered once it is
    /// committed or a hundred ticks of the simulator passed.
    fn ask(&self, request: &Request) -> Result<Answer> {
        let began = self.world.now();
        loop {
            let answer = self.once(request)?;
            let (Request::Sync { through, .. }, Answer::Synced(at)) = (request, &answer) else { return Ok(answer) };
            if at >= through || self.world.now().saturating_sub(began) >= TICK.saturating_mul(100) {
                return Ok(answer);
            }
            self.world.sleep(TICK);
        }
    }
    fn address(&self) -> &str {
        &self.address
    }
}

/// A client of `range`'s group asking its members while `alive`, waiting
/// by the world's clock.
pub(super) fn client(world: &Arc<World>, range: u64, alive: &Arc<AtomicBool>) -> Arc<LogClient> {
    let member = |index: usize| -> Arc<dyn Ask> {
        let address = format!("log{range}-{index}");
        Arc::new(SimMember { world: Arc::clone(world), range, index, address, alive: Arc::clone(alive) })
    };
    let nodes: BTreeMap<u32, Arc<dyn Ask>> = (1..=3_u32).zip(0..3_usize).map(|(id, i)| (id, member(i))).collect();
    let clock: Arc<dyn Clock> = Arc::<World>::clone(world);
    Arc::new(LogClient::over(range, nodes, (TICK.saturating_mul(100), TICK)).timed(clock))
}

/// The page node, asked in place by a node while it is alive.
pub(super) struct Pages {
    pub(super) world: Arc<World>,
    pub(super) node: Arc<PageNode>,
    pub(super) alive: Arc<AtomicBool>,
}

impl Ask for Pages {
    fn ask(&self, request: &Request) -> Result<Answer> {
        if !self.alive.load(Ordering::Acquire) || self.world.loses() {
            return Err(lost("the request was lost"));
        }
        Ok(self.node.answer(request))
    }
    fn address(&self) -> &'static str {
        "pages"
    }
}
