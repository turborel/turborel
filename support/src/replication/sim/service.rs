//! \[TOOL\] The log service in the simulator (RULES.md D3100 to D3102).
//! Each replica up is a log node's member of one group: the crate's real
//! driver over the real relay (`turborel_replication::service`), its
//! standby, kept on a disk of its own that outlives its crashes. Writers
//! speak to the members through the real wire and the real handler, each
//! request and answer encoded and decoded, a request lost or its answer
//! lost as the run's seed says, and a request asked again delivered twice
//! but an append, which a writer asks once.
//!
//! Two writers claim the group in turn, each claim with a nonce of its
//! own, and append records naming the nonce they hold, then sync them.
//! One waits to know its claim committed before it appends, as the
//! cluster's client does. The other appends as soon as its claim is
//! answered, as a client of another build might, and the service refuses
//! it until the claim is committed.
//! Every record a writer was told synced must be in the committed log
//! once, and no record is in it twice. Every record follows the claim of
//! its writer's nonce with no other claim between: a writer fenced
//! appends nothing more. After the calm, a read through the handler gives
//! every client record of the committed log, in order.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use turborel::db::Standby;
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel_replication::service::{Answer, LogMember, Refusal, Relay, Request, Wrapped, unwrap};
use turborel_replication::{Driver, Lsn, StateTransfer, WholeFiles};

use super::super::group::Make;
use super::{Plan, Rng, Runner, Violation, serving_primary};

/// Per mille, at each moment, that a writer acts.
const ACTS: u32 = 150;
/// Per mille of a writer's acts that claim the group.
const CLAIMS: u32 = 40;
/// Per mille of requests lost before they arrive.
const LOST: u32 = 30;
/// Per mille of answers lost after their request was handled.
const UNANSWERED: u32 = 30;
/// Per mille of requests asked again, delivered twice.
const TWICE: u32 = 30;
/// The group the members hold.
const GROUP: u64 = 1;

/// \[TOOL\] What a run of the log service did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServiceReport {
    /// Claims granted.
    pub claims: u64,
    /// Records told synced.
    pub synced: u64,
    /// Appends refused as fenced.
    pub fenced: u64,
    /// Syncs refused as in doubt.
    pub doubted: u64,
    /// Appends refused as their claim was not committed yet.
    pub unsettled: u64,
    /// Client records in the committed log.
    pub committed: u64,
}

/// The relays, each on its own disk, kept across its replica's crashes.
#[derive(Clone, Default)]
pub struct Relays(Arc<Mutex<Vec<Disk>>>);

/// A replica's disk, and its relay while it is up.
type Disk = Option<(Arc<dyn FileSystem>, Option<Arc<Relay>>)>;

impl Relays {
    /// Replica `index`'s relay, while it is up.
    pub fn relay(&self, index: usize) -> Option<Arc<Relay>> {
        self.0.lock().unwrap().get(index).cloned().flatten().and_then(|(_, relay)| relay)
    }
}

impl super::Host for Relays {
    fn open(&mut self, index: usize, _driver: &Arc<Driver>) -> Result<(Arc<dyn Standby>, Lsn), Violation> {
        let mut relays = self.0.lock().unwrap();
        if relays.len() <= index {
            relays.resize_with(index + 1, || None);
        }
        let slot = relays.get_mut(index).unwrap();
        let fs = slot.as_ref().map_or_else(|| -> Arc<dyn FileSystem> { Arc::new(MemoryFileSystem::new()) }, |(fs, _)| Arc::clone(fs));
        let relay = Arc::new(Relay::open(Arc::clone(&fs), Path::new("/relay")).map_err(|e| format!("replica {}: {e}", index + 1))?);
        let through = relay.state().through;
        *slot = Some((fs, Some(Arc::clone(&relay))));
        Ok((relay, through))
    }

    fn crashed(&mut self, index: usize) {
        if let Some(Some((_, relay))) = self.0.lock().unwrap().get_mut(index) {
            *relay = None;
        }
    }

    fn transfer(&mut self, _index: usize) -> Arc<dyn StateTransfer> {
        Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/transfer")))
    }
}

/// A writer, its claim and what it was told.
#[derive(Debug, Default)]
struct Writer {
    /// Its number.
    me: u64,
    /// The nonce and epoch of the claim it holds, if any.
    claim: Option<(u64, u64)>,
    /// A claim appended and not yet known committed: its nonce, its
    /// position and the view that appended it. A careful writer appends
    /// under a claim only once it knows it committed, as the cluster's
    /// client does.
    claiming: Option<(u64, Lsn, u64)>,
    /// Whether it appends as soon as its claim is answered, not knowing it
    /// committed, so the service must refuse it until it is.
    hasty: bool,
    /// Records appended, not yet told synced: the last position and the
    /// view they were appended in.
    pending: Option<(Lsn, u64, Vec<Vec<u8>>)>,
    /// Records appended so far, to name the next.
    count: u64,
}

/// What the writers were told, of every writer.
#[derive(Debug, Default)]
struct Told {
    synced: Vec<Vec<u8>>,
    report: ServiceReport,
}

/// The answer of replica `index` to `request`, through the wire, as the
/// network delivers it: none if the request or answer was lost.
fn ask(runner: &Runner<Relays>, rng: &mut Rng, index: usize, request: &Request) -> Option<Answer> {
    let (Some(driver), Some(relay)) = (runner.driver(index), runner.host.relay(index)) else { return None };
    let member = LogMember::over(GROUP, driver, relay);
    let frame = request.encode().unwrap();
    if rng.chance(LOST) {
        return None;
    }
    let decoded = Request::decode(&frame).unwrap();
    let mut answer = member.handle(&decoded, false);
    if !matches!(decoded, Request::Append { .. }) && rng.chance(TWICE) {
        answer = member.handle(&decoded, false);
    }
    if rng.chance(UNANSWERED) {
        return None;
    }
    Some(Answer::decode(&answer.encode().unwrap()).unwrap())
}

/// The member a writer asks: the primary serving, if one is, else any.
fn target(runner: &Runner<Relays>, rng: &mut Rng) -> usize {
    serving_primary(runner).map_or_else(|| rng.index(runner.world().replicas()), |(index, _)| index)
}

/// Writer `writer` asks replica `index` whether its claim `nonce`, at
/// `at` in `view`, is committed: held if it is, given up if refused in
/// doubt, else asked again later.
fn claimed(
    runner: &Runner<Relays>,
    rng: &mut Rng,
    (index, writer): (usize, &mut Writer),
    (nonce, at, view): (u64, Lsn, u64),
    told: &mut Told,
) {
    let answer = ask(runner, rng, index, &Request::Sync { group: GROUP, through: at, view });
    if let Some(Answer::Synced(committed)) = answer
        && committed >= at
    {
        writer.claim = Some((nonce, at.0));
        told.report.claims = told.report.claims.saturating_add(1);
        return;
    }
    if !matches!(answer, Some(Answer::Refused(Refusal::Failed(_)))) {
        writer.claiming = Some((nonce, at, view));
    }
}

/// Writer `writer` acts once: claims, appends or syncs.
fn act(runner: &Runner<Relays>, rng: &mut Rng, writer: &mut Writer, told: &mut Told) {
    let index = target(runner, rng);
    if let Some((through, view, records)) = writer.pending.take() {
        let answer = ask(runner, rng, index, &Request::Sync { group: GROUP, through, view });
        if let Some(Answer::Synced(committed)) = answer
            && committed >= through
        {
            told.report.synced = told.report.synced.saturating_add(u64::try_from(records.len()).unwrap());
            told.synced.extend(records);
            return;
        }
        if let Some(Answer::Refused(Refusal::Failed(why))) = &answer
            && why.contains("in doubt")
        {
            told.report.doubted = told.report.doubted.saturating_add(1);
            return;
        }
        writer.pending = Some((through, view, records));
        return;
    }
    if let Some((nonce, at, view)) = writer.claiming.take() {
        claimed(runner, rng, (index, writer), (nonce, at, view), told);
        return;
    }
    let Some((nonce, epoch)) = writer.claim.filter(|_| !rng.chance(CLAIMS)) else {
        let nonce = rng.bits();
        let address = format!("writer{}:{nonce}", writer.me);
        if let Some(Answer::Claimed { at, view }) =
            ask(runner, rng, index, &Request::Claim { group: GROUP, nonce, address, link: String::new() })
        {
            (writer.claim, writer.claiming) = (None, Some((nonce, at, view)));
            if writer.hasty {
                (writer.claim, writer.claiming) = (Some((nonce, at.0)), None);
                told.report.claims = told.report.claims.saturating_add(1);
            }
        }
        return;
    };
    append(runner, rng, (index, writer), (epoch, nonce), told);
}

/// Writer `writer` appends two records to replica `index` under its claim
/// `epoch` of `nonce`.
fn append(runner: &Runner<Relays>, rng: &mut Rng, (index, writer): (usize, &mut Writer), (epoch, nonce): (u64, u64), told: &mut Told) {
    let records: Vec<Vec<u8>> =
        (0..2_u64).map(|n| format!("{nonce}:{}:{}", writer.me, writer.count.saturating_add(n)).into_bytes()).collect();
    writer.count = writer.count.saturating_add(2);
    let answer = ask(runner, rng, index, &Request::Append { group: GROUP, epoch, nonce, records: records.clone() });
    if let Some(Answer::Appended { view, positions }) = answer {
        writer.pending = positions.last().map(|&last| (last, view, records));
    } else if let Some(Answer::Refused(Refusal::Fenced(_))) = answer {
        told.report.fenced = told.report.fenced.saturating_add(1);
        writer.claim = None;
    } else if let Some(Answer::Refused(Refusal::Unsettled(_))) = answer {
        told.report.unsettled = told.report.unsettled.saturating_add(1);
    }
}

/// \[TOOL\] Runs the log service under `plan` from `seed`, each replica's
/// consensus made by `make`, and checks it as the module's documentation
/// tells.
///
/// # Errors
///
/// The first violation found, naming the seed and the moment.
pub fn simulate_service(seed: u64, plan: &Plan, make: &Make) -> Result<ServiceReport, Violation> {
    let mut runner = Runner::plugged(seed, *plan, (make, Relays::default()), None)?;
    let mut rng = Rng::new(seed ^ 0x5e41_11ce);
    let mut writers = [Writer { me: 1, ..Writer::default() }, Writer { me: 2, hasty: true, ..Writer::default() }];
    let mut told = Told::default();
    while !runner.world().over() {
        runner.moment()?;
        let now = runner.world().now();
        for writer in &mut writers {
            if plan.appending(now) && rng.chance(ACTS) {
                act(&runner, &mut rng, writer, &mut told);
            }
        }
    }
    checked(&mut runner, &mut rng, &told)
}

/// The end checks, of the committed log and of a read through a member.
fn checked(runner: &mut Runner<Relays>, rng: &mut Rng, told: &Told) -> Result<ServiceReport, Violation> {
    let log = runner.world().committed_log().to_vec();
    let mut report = told.report;
    let mut claimed = None;
    let mut seen: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    let mut data = Vec::new();
    for record in &log {
        match unwrap(record).map_err(|e| runner.world().fail(&format!("a committed record: {e}")))? {
            Wrapped::Claim(nonce, _, _) => claimed = Some(nonce),
            Wrapped::Floor(_) => {}
            Wrapped::Data(body) => {
                let text = String::from_utf8_lossy(body).into_owned();
                let nonce = text.split(':').next().and_then(|n| n.parse::<u64>().ok());
                if nonce != claimed {
                    return Err(runner.world().fail(&format!("record {text} follows the claim of {claimed:?}, not its writer's")));
                }
                *seen.entry(body.to_vec()).or_default() += 1;
                data.push(body.to_vec());
            }
        }
    }
    if let Some((record, _)) = seen.iter().find(|&(_, &count)| count > 1) {
        return Err(runner.world().fail(&format!("record {} is committed twice", String::from_utf8_lossy(record))));
    }
    if let Some(lost) = told.synced.iter().find(|r| !seen.contains_key(*r)) {
        return Err(runner.world().fail(&format!("record {} was told synced and is lost", String::from_utf8_lossy(lost))));
    }
    report.committed = u64::try_from(data.len()).unwrap_or(u64::MAX);
    read_back(runner, rng, &data)?;
    Ok(report)
}

/// A read from the start through the primary's handler, which must give
/// `data`, the client records of the committed log, in order.
fn read_back(runner: &mut Runner<Relays>, rng: &mut Rng, data: &[Vec<u8>]) -> Result<(), Violation> {
    let Some((index, _)) = serving_primary(runner) else { return Err(runner.world().fail("no primary serves after the calm")) };
    let mut read = Vec::new();
    let mut from = Lsn(1);
    for _ in 0_u32..10_000_u32 {
        let Some(answer) = ask(runner, rng, index, &Request::Read { group: GROUP, from, most: 1_u32 << 16_u32 }) else { continue };
        let Answer::Records { committed, records } = answer else {
            return Err(runner.world().fail(&format!("a read was answered so: {answer:?}")));
        };
        let Some(&(last, _)) = records.last() else { break };
        read.extend(records.into_iter().map(|(_, r)| r));
        from = Lsn(last.0.saturating_add(1));
        if from > committed {
            break;
        }
    }
    let wanted = data.len().min(read.len());
    if read.get(..wanted) != data.get(..wanted) || read.len() < data.len() {
        return Err(runner.world().fail(&format!("a read gave {} records, not the {} committed in order", read.len(), data.len())));
    }
    Ok(())
}
