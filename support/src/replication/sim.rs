//! A deterministic simulator of a replica group (RULES.md D57, R-TEST-5).
//! From a seed it makes a run of moments. In them frames are delayed,
//! dropped, duplicated and reordered, and the group is partitioned.
//! Replicas crash and are made again from their journals. Disks are slow,
//! lose writes not yet durable, and fail. Disks turn slow a while, each
//! sync of their journals waiting as long. Disks fill a while, and their
//! replicas are started again in place. The group is reconfigured, with
//! spares joining as members leave, and its primacy handed over. The
//! primary's database appends records. The [`Checker`] checks every step.
//! A replica that learns an epoch without it must be told it was removed,
//! its database refusing statements, by the end of its driver's turn
//! (RULES.md D3333). Then, with the faults stopped, the group must converge. Every member's database must hold the
//! committed log, and every replica that left must be removed. A failure
//! names its seed, so its run can be made again exactly.
//!
//! The group is the [`World`]. Each replica up has the crate's real driver
//! (`sim/ground.rs`) over its database. The database is either modeled as
//! the records it holds ([`simulate`]), or it is a real Turborel database
//! ([`simulate_databases`]). A real one follows its replica's log through
//! the core's `Standby` seam and serves SQL when its replica is primary.

mod checker;
mod cluster;
mod databases;
mod epochs;
mod ground;
mod network;
mod parts;
pub mod plans;
mod plugged;
mod rng;
mod seeding;
mod service;
mod speech;
mod world;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use turborel::bytes::{Put, Reader};
use turborel::db::{ExportedFile, Standby, StateSource};
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, Lsn};
use turborel_replication::{Driver, StateTransfer, WholeFiles};

pub use checker::{Checker, Violation};
pub use cluster::{ClusterFaults, ClusterPlan, ClusterReport, cluster_plan, simulate_cluster};
pub use databases::{AppendsReport, DatabaseReport, Replicas, simulate_appends, simulate_databases, simulate_databases_plugged};
pub use epochs::Epochs;
pub use ground::{Host, Runner};
pub use network::{Link, Network, Weather};
pub use plugged::{ALL_PARTS, Part, Plug, Plugging};
pub use rng::{PER_MILLE, Rng};
pub use service::{Relays, ServiceReport, simulate_service};
pub use speech::Speech;
pub use world::{Moved, World};

use super::group::Make;

/// Per mille, at each moment, that a modelled database up takes a
/// checkpoint.
const CHECKPOINTS: u32 = 10;

/// The faults of a run, as chances.
#[derive(Debug, Clone, Copy)]
pub struct Faults {
    /// The network's.
    pub weather: Weather,
    /// Per mille, at each moment no partition stands, that one begins.
    pub partition: u32,
    /// The most moments a partition stands.
    pub partition_moments: u64,
    /// Per mille, at each moment, that a replica up crashes.
    pub crash: u32,
    /// The most moments a replica crashed stays down.
    pub down_moments: u64,
    /// Per mille of journal writes, while faulty, on which the disk fails,
    /// and its replica crashes (fail-stop).
    pub disk_error: u32,
    /// Per mille of crashes in which the replica's journal is lost, one
    /// replica at a time. Made again, it recovers from the group.
    pub lose_journal: u32,
    /// Per mille of the journals lost whose replica is made again seeded
    /// from a backup of the group and the archive, where its database is
    /// modelled (`sim/seeding.rs`, RULES.md D1492).
    pub seed: u32,
    /// The most moments a journal write takes to be durable.
    pub write_moments: u64,
    /// Per mille, at each moment, that the primary's database is asked a
    /// reconfiguration, while spares wait. A spare joins, and a member leaves.
    pub reconfigure: u32,
    /// Per mille, at each moment, that the primary's database is asked to
    /// hand its primacy to a member at random (RULES.md D1490).
    pub hand_over: u32,
    /// Per mille, at each moment, that the disk of a member up fills,
    /// while fewer than half the members' are full. Its journal's writes
    /// and its database's files then fail of I/O, and its replica is
    /// started again in place, as its node's job starts it, not crashed
    /// (RULES.md D1429).
    pub disk_full: u32,
    /// The most moments a disk stays full.
    pub full_moments: u64,
    /// Per mille of restarts at a new address, the old one dropping every
    /// packet. The others' links to the replica are lost until each is
    /// found dead and made again (`Network::moved`, RULES.md D1621).
    pub moved: u32,
    /// Per mille, at each moment no stall stands, that the whole group
    /// stalls, as a process frozen or starved of a processor does. No
    /// driver takes a turn, while frames arrive and ticks come due
    /// (RULES.md D1624).
    pub stall: u32,
    /// The most moments a stall stands.
    pub stall_moments: u64,
    /// Per mille of journal writes, while faulty, on which the disk turns
    /// slow, while it is not. Its writes then become durable only once it
    /// is quick again, and each sync of its journal waits until then,
    /// holding the job that waits on it (RULES.md D1635).
    pub slow_sync: u32,
    /// The most moments a disk stays slow.
    pub slow_moments: u64,
    /// \[DESIGN\] Per mille, at each moment no member is deaf, that one
    /// member other than the last primary hears none of the others while
    /// they hear it, as one cut off on its incoming links (RULES.md D1620,
    /// D1682, D4182).
    pub deaf: u32,
    /// The most moments a member stays deaf.
    pub deaf_moments: u64,
    /// \[DESIGN\] Per mille, at each moment, that every replica up
    /// crashes at once, as a power cut or a kill of every process stops a
    /// whole group, each losing the writes its disk had not made durable
    /// (RULES.md D3803).
    pub whole: u32,
    /// \[DESIGN\] Per mille, at each moment no link is cut, that links are cut
    /// both ways each by an even chance, and that a member not the last
    /// primary is cut off alone, each for up to `partition_moments`
    /// (`World::part`, RULES.md D4182, D4183).
    pub parting: (u32, u32),
}

/// What a run is, its group, how long, how busy, and its faults.
#[derive(Debug, Clone, Copy)]
pub struct Plan {
    /// Replicas in the group at first.
    pub replicas: u32,
    /// Replicas besides, numbered after them, each joining the group by a
    /// reconfiguration, as a member leaves.
    pub spares: u32,
    /// Moments with faults.
    pub faulty: u64,
    /// Moments after, with no faults, in the first half of which records are
    /// still appended. By their end the group must have converged.
    pub calm: u64,
    /// Per mille, at each moment, that the primary's database appends.
    pub append: u32,
    /// Moments between a replica's ticks.
    pub tick_moments: u64,
    /// The bytes of the log a replica keeps before its database's last
    /// checkpoint at least (log retention). Records before are let go, and
    /// a replica behind them fetches a state transfer.
    pub retain_bytes: u64,
    /// The faults.
    pub faults: Faults,
    /// \[EXTENSION\] Per mille, at each moment, that a reader on the
    /// primary's real database reads spread over the members
    /// (`sim/databases/spreading.rs`).
    pub spread: u32,
    /// \[DESIGN\] The last replicas, the spares counted, that speak none
    /// of the links' capabilities, as members of a build without them
    /// (`sim/speech.rs`).
    pub plain: u32,
}

impl Plan {
    /// Whether, at moment `now`, the primary's database still appends, as it
    /// does in the faulty moments and the first half of the calm.
    pub fn appending(&self, now: u64) -> bool {
        now < self.faulty + self.calm / 2
    }
}

/// What a run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Records committed, at the end.
    pub committed: usize,
    /// The last view a primary served.
    pub view: u64,
    /// Crashes.
    pub crashes: u64,
    /// Records appended.
    pub appended: u64,
    /// Outcomes told of records in doubt.
    pub outcomes: usize,
    /// State transfers installed.
    pub transfers: u64,
    /// Journals lost in crashes.
    pub journals_lost: u64,
    /// The last epoch entered, the count of reconfigurations done.
    pub epochs: u64,
    /// Replicas removed from the group, and told so.
    pub removed: u64,
    /// \[EXTENSION\] Plug-ins' stand-ins killed (`sim/plugged.rs`).
    pub plugin_kills: u64,
    /// Disks filled.
    pub fills: u64,
    /// Replicas started again in place, their disks having filled.
    pub restarts: u64,
    /// Hand-overs of the primacy begun (RULES.md D1490).
    pub handed_over: u64,
    /// Members made again seeded from a backup (RULES.md D1492).
    pub seeded: u64,
    /// Stalls of the whole group (RULES.md D1624).
    pub stalls: u64,
    /// Syncs of a journal that waited on a slow disk, holding the job that
    /// waited (RULES.md D1635).
    pub slowed: u64,
    /// \[DESIGN\] Frames the consensus sent a member whose link does not
    /// speak them, each withheld (`sim/speech.rs`).
    pub strays: u64,
    /// \[DESIGN\] Members made deaf for a while (`Faults::deaf`).
    pub deafened: u64,
    /// \[DESIGN\] Crashes of the whole group at once (`Faults::whole`).
    pub wholes: u64,
    /// \[DESIGN\] Links cut at random or members cut off alone (`Faults::parting`).
    pub parted: u64,
}

/// A database modelled as the records it holds, in order. It follows by
/// holding the records it is given. Opened again, it keeps those it was
/// given to replay, which were committed, as a database keeps what its
/// checkpoints hold. It drops those it appended as primary, which may not
/// have been committed. A checkpoint of its own keeps every committed
/// record it holds and lets its replica's log go through it. Its export is
/// its replayed records, which another model installs in place of its own.
#[derive(Default)]
pub struct Model {
    held: Mutex<Vec<Vec<u8>>>,
    /// How many of them it was given to replay, kept when opened again.
    replayed: Mutex<usize>,
    /// Whether its replica was removed from the group.
    retired: std::sync::atomic::AtomicBool,
}

impl Model {
    /// The records it holds.
    pub fn records(&self) -> Vec<Vec<u8>> {
        self.held.lock().unwrap().clone()
    }

    /// A checkpoint. Every record held through `committed` is kept, as
    /// replayed, but not those it appended as primary not yet committed,
    /// whose commit a database's checkpoint waits on. It keeps never less
    /// than it kept, as what it replayed is committed. It gives the
    /// position it then holds the log through.
    fn checkpoint(&self, committed: Lsn) -> Lsn {
        let held = self.held.lock().unwrap().len().min(usize::try_from(committed.0).unwrap_or(usize::MAX));
        let mut replayed = self.replayed.lock().unwrap();
        *replayed = held.max(*replayed);
        Lsn(u64::try_from(*replayed).unwrap())
    }

    /// Made anew holding `records`, all replayed, as a seed makes a
    /// member's database from a backup (RULES.md D1492).
    fn seed(&self, records: &[Vec<u8>]) {
        *self.held.lock().unwrap() = records.to_vec();
        *self.replayed.lock().unwrap() = records.len();
    }

    /// Whether its replica was removed from the group.
    pub fn retired(&self) -> bool {
        self.retired.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Holds `record`, at `at`, the position after its last.
    fn hold(&self, at: Lsn, record: Vec<u8>) -> Result<()> {
        let mut held = self.held.lock().unwrap();
        if at.0 != u64::try_from(held.len()).unwrap() + 1 {
            return Err(SqlError::new(Code::Api, format!("[TOOL] record {} given after {}", at.0, held.len())));
        }
        held.push(record);
        Ok(())
    }
}

impl Standby for Model {
    /// One retired refuses records, as a real database does (RULES.md
    /// D3332).
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        if self.retired() {
            return Err(SqlError::new(Code::TransactionState, "[TOOL] records delivered to a retired database"));
        }
        let mut last = Lsn(0);
        for read in records {
            let (at, record) = read?;
            self.hold(at, record)?;
            last = at;
        }
        *self.replayed.lock().unwrap() = self.held.lock().unwrap().len();
        Ok(last)
    }

    fn promote(&self, _log: Arc<dyn Log>) -> Result<()> {
        Ok(())
    }

    fn depose(&self) -> Result<()> {
        Ok(())
    }

    fn reopen(&self) -> Result<Lsn> {
        let replayed = *self.replayed.lock().unwrap();
        self.held.lock().unwrap().truncate(replayed);
        Ok(Lsn(u64::try_from(replayed).unwrap()))
    }

    fn export(&self) -> Result<Box<dyn StateSource>> {
        let (held, replayed) = (self.held.lock().unwrap(), *self.replayed.lock().unwrap());
        let mut image = Vec::new();
        image.put_u32(u32::try_from(replayed).unwrap());
        for record in held.iter().take(replayed) {
            image.put_bytes(record);
        }
        Ok(Box::new(Exported(image)))
    }

    fn import(&self, source: Box<dyn StateSource>) -> Result<Lsn> {
        let mut r = Reader::new(source.image(), "a model's export");
        let count = usize::try_from(r.u32()?).unwrap();
        let mut records = Vec::with_capacity(count);
        for _ in 0..count {
            records.push(r.bytes()?.to_vec());
        }
        r.finish()?;
        *self.held.lock().unwrap() = records;
        *self.replayed.lock().unwrap() = count;
        Ok(Lsn(u64::try_from(count).unwrap()))
    }

    fn retire(&self) -> Result<()> {
        self.retired.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }
}

/// A model's export. Its image is its replayed records, their count and
/// then each one's length and bytes. It has no file.
struct Exported(Vec<u8>);

impl StateSource for Exported {
    fn image(&self) -> &[u8] {
        &self.0
    }

    fn files(&self) -> &[ExportedFile] {
        &[]
    }

    fn read(&mut self, _: usize, _: u64, _: &mut [u8]) -> Result<usize> {
        Ok(0)
    }
}

/// A replica's modelled database, kept across its crashes as files are,
/// and whether its replica is up.
#[derive(Default, Clone)]
struct KeptModel {
    model: Arc<Model>,
    up: bool,
}

/// The modelled databases of a run, each kept from its replica's first
/// start, as a handle shared with the run's ground.
#[derive(Default, Clone)]
pub struct Models(Arc<Mutex<Vec<KeptModel>>>);

impl Models {
    /// Replica `index`'s database, while it is up.
    fn model(&self, index: usize) -> Option<Arc<Model>> {
        self.0.lock().unwrap().get(index).filter(|kept| kept.up).map(|kept| Arc::clone(&kept.model))
    }
}

impl Host for Models {
    fn open(&mut self, index: usize, _driver: &Arc<Driver>) -> std::result::Result<(Arc<dyn Standby>, Lsn), Violation> {
        let mut models = self.0.lock().unwrap();
        if models.len() <= index {
            models.resize_with(index + 1, KeptModel::default);
        }
        let kept = &mut models[index];
        kept.up = true;
        let holds = kept.model.reopen().map_err(|e| format!("replica {}: {e}", index + 1))?;
        let model: Arc<Model> = Arc::clone(&kept.model);
        Ok((model, holds))
    }

    /// A crash keeps what its checkpoints hold, as `reopen` does.
    fn crashed(&mut self, index: usize) {
        self.0.lock().unwrap()[index].up = false;
    }

    fn seeds(&self) -> bool {
        true
    }

    fn seeded(&mut self, index: usize, records: &[Vec<u8>]) {
        if let Some(kept) = self.0.lock().unwrap().get(index) {
            kept.model.seed(records);
        }
    }

    fn transfer(&mut self, _index: usize) -> Arc<dyn StateTransfer> {
        Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/transfer")))
    }
    fn refuses(&self, index: usize) -> Option<bool> {
        self.model(index).map(|model| model.retired())
    }
}

/// Runs `plan` from `seed`, each replica made by `make`, each replica's
/// database modelled as the records it holds.
///
/// # Errors
///
/// The first violation found, naming the seed and the moment.
pub fn simulate(seed: u64, plan: &Plan, make: &Make) -> std::result::Result<Report, Violation> {
    simulate_plugged(seed, plan, make, None)
}

/// Runs `plan` from `seed` as `simulate` does, the replicas' parts served
/// by stand-in plug-ins as `plugging` says, which die at moments the seed
/// chooses (RULES.md D270). Each death fails its replica stop.
///
/// # Errors
///
/// The first violation found, naming the seed and the moment.
pub fn simulate_plugged(seed: u64, plan: &Plan, make: &Make, plugging: Option<Plugging>) -> std::result::Result<Report, Violation> {
    let plug = plugging.map(|p| Plug::new(p, seed));
    let mut runner = Runner::plugged(seed, *plan, (make, Models::default()), plug.clone())?;
    let mut rng = Rng::new(seed);
    let (mut calm_from, mut before) = (None, 0);
    while !runner.world().over() {
        if runner.world().calm() && calm_from.is_none() {
            calm_from = Some(runner.world().report().appended);
            before = runner.world().committed_log().len();
        }
        runner.moment()?;
        let now = runner.world().now();
        if plan.appending(now) && rng.chance(plan.append) {
            append(&mut runner, &mut rng)?;
        }
        if rng.chance(CHECKPOINTS) {
            checkpoint(&mut runner, &mut rng);
        }
        if !runner.world().calm() && rng.chance(plan.faults.reconfigure) {
            reconfigure(&mut runner, &mut rng)?;
        }
        if !runner.world().calm() && rng.chance(plan.faults.hand_over) {
            let to = rng.index(runner.world().replicas());
            hand_over(&mut runner, to)?;
        }
    }
    let mut report = converged(&mut runner, (before, calm_from.unwrap_or(0)))?;
    report.plugin_kills = plug.map_or(0, |p| p.kills());
    Ok(report)
}

/// The replica whose database serves as primary, and the view, if it
/// serves and asked no reconfiguration in the view. After one, it takes
/// no record.
fn serving_primary<H: Host + Clone + 'static>(runner: &Runner<H>) -> Option<(usize, u64)> {
    let index = runner.primary()?;
    let view = runner.driver(index)?.serving()?;
    let world = runner.world();
    if world.epochs.pending(world.id(index), view) {
        return None;
    }
    Some((index, view))
}

/// A reconfiguration asked of the primary's database, if one serves and
/// a spare waits. The spare joins and a member leaves. The record of it is
/// held, as any appended is.
fn reconfigure(runner: &mut Runner<Models>, rng: &mut Rng) -> std::result::Result<(), Violation> {
    let Some((index, view)) = serving_primary(runner) else { return Ok(()) };
    let (Some(driver), Some(model)) = (runner.driver(index), runner.host.model(index)) else { return Ok(()) };
    let next = {
        let mut world = runner.world();
        let (id, spare) = (world.id(index), world.spare_to_add());
        world.epochs.propose(rng, (id, view), spare)
    };
    let Some(next) = next else { return Ok(()) };
    let members: Vec<(u32, String)> = next.iter().map(|id| (id.0, format!("node{}:1", id.0))).collect();
    let record = format!("{}:{}:members {:?}", runner.world().seed(), index, next).into_bytes();
    runner.world().report().appended += 1;
    match driver.log().reconfigure(&record, &members) {
        Ok(at) => model.hold(at, record).map_err(|e| runner.world().fail(&format!("replica {}: {e}", index + 1))),
        // Its disk failed as it persisted the record, so the next moment
        // crashes it.
        Err(_) => Ok(()),
    }
}

/// The primary's database asks its primacy be handed to the replica at
/// `to`, if one serves. Begun, the primary has stopped serving as the call
/// returns, before the member can serve (RULES.md D1490). The call waits on
/// the group, moments passing within it.
pub(super) fn hand_over<H: Host + Clone + 'static>(runner: &mut Runner<H>, to: usize) -> std::result::Result<(), Violation> {
    let Some((index, _)) = serving_primary(runner) else { return Ok(()) };
    let Some(driver) = runner.driver(index) else { return Ok(()) };
    let member = runner.world().id(to);
    if driver.log().hand_over(member.0).is_ok() {
        runner.world().report().handed_over += 1;
        if driver.serving().is_some() {
            return Err(runner.world().fail(&format!("replica {} handed its primacy over but serves on", index + 1)));
        }
    }
    runner.world().check()
}

/// A checkpoint of the database of a replica up, taken at random. Its
/// replica's log is let go through what it then holds. If the retention
/// fails to be written, the disk failed, and the next moment crashes the
/// replica.
fn checkpoint(runner: &mut Runner<Models>, rng: &mut Rng) {
    let index = rng.index(runner.world().replicas());
    let (Some(driver), Some(model)) = (runner.driver(index), runner.host.model(index)) else { return };
    let holds = model.checkpoint(driver.committed());
    let _failed = driver.log().truncate_before(Lsn(holds.0.saturating_add(1)));
}

/// A record appended by the database of the replica serving as primary,
/// if one does, and asked no reconfiguration in its view.
fn append(runner: &mut Runner<Models>, rng: &mut Rng) -> std::result::Result<(), Violation> {
    let Some((index, _)) = serving_primary(runner) else { return Ok(()) };
    let (Some(driver), Some(model)) = (runner.driver(index), runner.host.model(index)) else { return Ok(()) };
    let record = format!("{}:{}:{}", runner.world().seed(), index, rng.bits()).into_bytes();
    runner.world().report().appended += 1;
    match driver.log().append(&record) {
        Ok(at) => model.hold(at, record).map_err(|e| runner.world().fail(&format!("replica {}: {e}", index + 1))),
        // Its disk failed as it persisted the record, so the next moment
        // crashes it.
        Err(_) => Ok(()),
    }
}

/// The lags the primary at `primary` shows, if it knows them (RULES.md
/// D1489). They are of its group's other members alone.
fn lags_known(runner: &Runner<Models>, primary: usize) -> std::result::Result<(), Violation> {
    let lags = runner.driver(primary).and_then(|d| d.lags()).unwrap_or_default();
    let mut world = runner.world();
    let me = world.id(primary);
    let members: Vec<_> = (0..world.replicas()).filter(|&i| world.joined(i) && !world.left(i)).map(|i| world.id(i)).collect();
    match lags.into_iter().find(|(m, _)| *m == me || !members.contains(m)) {
        Some((m, lag)) => Err(world.fail(&format!("the primary shows member {}, not of its group, lagging {lag:?}", m.0))),
        None => Ok(()),
    }
}

/// The end. Every member's database holds the committed log, which grew
/// while calm if records were appended. Every replica that left the group
/// was told it is removed, and its database retired. A replica serves as
/// primary, and the lags it shows are of its group. The outcomes told
/// agree with the log.
fn converged(runner: &mut Runner<Models>, (before, calm_from): (usize, u64)) -> std::result::Result<Report, Violation> {
    let committed = runner.world().committed_log().to_vec();
    let replicas = runner.world().replicas();
    for index in (0..replicas).filter(|&i| runner.world().joined(i)) {
        let model = runner.host.model(index);
        if runner.world().left(index) {
            let retired = model.is_some_and(|m| m.retired());
            if !runner.world().removed_told(index) || !retired {
                let told = runner.world().removed_told(index);
                return Err(runner
                    .world()
                    .fail(&format!("replica {} left the group but was not removed: told {told}, retired {retired}", index + 1)));
            }
            continue;
        }
        let held = model.map(|m| m.records()).unwrap_or_default();
        if held != committed {
            let (count, all) = (held.len(), committed.len());
            let standing = runner.driver(index).map_or_else(|| "down".to_owned(), |d| d.describe());
            return Err(runner.world().fail(&format!(
                "replica {} did not converge: its database holds {count} records of {all} committed; its replica: {standing}",
                index + 1
            )));
        }
    }
    if committed.len() == before && runner.world().report().appended > calm_from {
        let standings = runner.standings();
        return Err(runner.world().fail(&format!("nothing was committed while calm; the replicas: {standings}")));
    }
    let Some(primary) = runner.primary() else {
        let standings = runner.standings();
        return Err(runner.world().fail(&format!("no replica serves as primary after the calm; the replicas: {standings}")));
    };
    lags_known(runner, primary)?;
    runner.world().finish()
}
