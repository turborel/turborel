//! The parts of a simulated replica its driver is made of, as the world
//! keeps them (`sim/world.rs`). They are its disk, its journal on it, its
//! ticks, and its watch. Through the watch the world checks what the driver
//! carries out.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use turborel::error::{Code, Result, SqlError};
use turborel_replication::driver::{Inbox, Ticker, Watch};
use turborel_replication::{Configuration, Lsn, Mark, Recovered, ReplicaEvent, ReplicaId};

use super::super::Journal;
use super::world::World;
use super::{Link, Plan, Rng, Violation};

/// A replica made again, with what its journal holds and the parts its
/// driver is made of.
pub struct Started {
    /// Whether it is a new group's replica, made as the run begins. The
    /// others are made from their journals, recovering if those hold
    /// nothing, as a node started without `--owner`.
    pub new_group: bool,
    /// What its journal holds.
    pub recovered: Recovered,
    /// Its disk, with its journal on it.
    pub disk: Arc<Mutex<Disk>>,
    /// Its end of the network.
    pub link: Arc<Link>,
    /// Where its frames arrive.
    pub inbox: Arc<Inbox>,
    /// Its ticks due.
    pub ticks: Arc<SimTicks>,
}

/// A replica's disk. It holds its journal, the moments its writes waiting
/// become durable, and its own chances of failing and turning slow.
pub struct Disk {
    pub(super) journal: Journal,
    pub(super) due: VecDeque<u64>,
    pub(super) rng: Rng,
    pub(super) now: u64,
    pub(super) write_moments: u64,
    pub(super) error: u32,
    /// Whether a write failed since the replica last started.
    pub(super) failed: bool,
    /// The moment a full disk has room again, 0 if it has room.
    pub(super) full_until: u64,
    /// Whether it filled since the replica last started. A failure of I/O
    /// then starts the replica again in place (RULES.md D1429).
    pub(super) filled: bool,
    /// Per mille of writes on which it turns slow, while faulty, and the
    /// most moments it stays so (`Faults::slow_sync`).
    slow: (u32, u64),
    /// The moment its faults end.
    faulty: u64,
    /// The moment it is quick again, while it is slow. Its writes become
    /// durable then, not before.
    pub(super) slow_until: u64,
    /// Whether a sync waited on it while slow since this was last taken.
    /// The job that waited is held until it is quick (RULES.md D1635).
    pub(super) waited: bool,
}

impl Disk {
    /// A disk with an empty journal, its chances `rng`'s, its faults
    /// `plan`'s.
    pub(super) fn new(rng: Rng, plan: &Plan) -> Disk {
        let (write_moments, error) = (plan.faults.write_moments, plan.faults.disk_error);
        let (slow, faulty) = ((plan.faults.slow_sync, plan.faults.slow_moments), plan.faulty);
        let (journal, due) = (Journal::default(), VecDeque::new());
        Disk {
            journal,
            due,
            rng,
            now: 0,
            write_moments,
            error,
            failed: false,
            full_until: 0,
            filled: false,
            slow,
            faulty,
            slow_until: 0,
            waited: false,
        }
    }

    /// Takes whether a sync waited on it while slow, and the moment it is
    /// quick again.
    pub(super) fn take_waited(&mut self) -> Option<u64> {
        std::mem::take(&mut self.waited).then_some(self.slow_until)
    }

    /// Refuses a write while the disk is full, writing nothing.
    fn room(&self) -> Result<()> {
        if self.now < self.full_until {
            return Err(SqlError::new(Code::Io, "[TOOL] the simulated disk is full"));
        }
        Ok(())
    }

    /// A write given. It notes the moment the write becomes durable, and
    /// fails if the disk fails, which it does only while faulty, so the
    /// calm after the faults is calm.
    fn write(&mut self) -> Result<()> {
        if self.slow.0 > 0 && self.now < self.faulty && self.now >= self.slow_until && self.rng.chance(self.slow.0) {
            self.slow_until = self.now + self.rng.between(1, self.slow.1);
        }
        let due = self.now + self.rng.between(1, self.write_moments);
        self.due.push_back(due);
        if self.now < self.faulty && self.rng.chance(self.error) {
            self.failed = true;
            return Err(SqlError::new(Code::Io, "[TOOL] the simulated disk failed"));
        }
        Ok(())
    }
}

/// A replica's journal, as its driver writes it, on its disk. The marks,
/// truncations and retentions written are noted in the world's trail.
pub struct SimJournal {
    disk: Arc<Mutex<Disk>>,
    id: ReplicaId,
    world: Arc<Mutex<World>>,
}

impl turborel_replication::Journal for SimJournal {
    fn durable(&self) -> bool {
        true
    }

    fn persist(&mut self, at: Lsn, record: &[u8]) -> Result<()> {
        let mut disk = self.disk.lock().unwrap();
        disk.room()?;
        disk.journal.persist(at, turborel_replication::Record::from(record))?;
        disk.write()
    }

    fn truncate(&mut self, after: Lsn) -> Result<()> {
        self.world.lock().unwrap().note(self.id, &format!("truncated after {}", after.0));
        let mut disk = self.disk.lock().unwrap();
        disk.room()?;
        disk.journal.truncate(after);
        disk.write()
    }
    fn retain(&mut self, through: Lsn) -> Result<()> {
        self.world.lock().unwrap().note(self.id, &format!("retained through {}", through.0));
        let mut disk = self.disk.lock().unwrap();
        disk.room()?;
        disk.journal.retain(through);
        disk.write()
    }

    fn mark(&mut self, at: Lsn, mark: &Mark) -> Result<()> {
        let members: Vec<u32> = mark.configuration.iter().map(|m| m.id.0).collect();
        self.world.lock().unwrap().note(self.id, &format!("marked {} as epoch {} of {members:?}", at.0, mark.epoch));
        let mut disk = self.disk.lock().unwrap();
        disk.room()?;
        disk.journal.mark(at, mark);
        disk.write()
    }

    fn persist_state(&mut self, state: &[u8]) -> Result<()> {
        let mut disk = self.disk.lock().unwrap();
        disk.room()?;
        disk.journal.persist_state(state.to_vec());
        disk.due.clear();
        Ok(())
    }

    /// The writes the world made durable, as their moments came, so the disk
    /// is slower than the driver. While the disk is slow and writes wait, it
    /// notes that the sync waited, and the job that called it is held until
    /// the disk is quick (`Ground`, RULES.md D1635).
    fn sync(&mut self) -> Result<Vec<Lsn>> {
        let mut disk = self.disk.lock().unwrap();
        disk.waited |= disk.now < disk.slow_until && !disk.due.is_empty();
        Ok(disk.journal.take_owed())
    }

    fn flush(&mut self) -> Result<Vec<Lsn>> {
        let mut disk = self.disk.lock().unwrap();
        disk.due.clear();
        Ok(disk.journal.flush())
    }

    fn delivered(&mut self, through: Lsn) -> Result<()> {
        let mut disk = self.disk.lock().unwrap();
        disk.room()?;
        disk.journal.delivered(through);
        disk.write()
    }

    fn delivered_durable(&self) -> Option<Lsn> {
        Some(self.disk.lock().unwrap().journal.delivered_durable())
    }
}

/// The ticks due to a replica's driver, counted by the world.
#[derive(Default)]
pub struct SimTicks(pub(super) AtomicU64);

impl Ticker for SimTicks {
    fn take(&self) -> u64 {
        self.0.swap(0, Ordering::AcqRel)
    }

    fn ticks_now(&self, taken: u64) -> u64 {
        taken.saturating_add(self.0.load(Ordering::Acquire))
    }
}

/// What a replica's driver tells, checked by the world.
pub struct SimWatch {
    id: ReplicaId,
    world: Arc<Mutex<World>>,
}

impl SimWatch {
    /// Notes in the world a violation found, if one was.
    fn noted(&self, found: std::result::Result<(), Violation>) {
        if let Err(why) = found {
            self.world.lock().unwrap().fail(&why);
        }
    }
}

impl Watch for SimWatch {
    fn committed(&self, (first, through): (Lsn, Lsn), log: &[turborel_replication::Record]) {
        let mut world = self.world.lock().unwrap();
        world.note(self.id, &format!("committed through {} after {}", through.0, first.0));
        world.report.committed = world.report.committed.max(usize::try_from(through.0).unwrap());
        let found = world.checker.commit(self.id, first.0, log);
        drop(world);
        self.noted(found);
    }

    fn serving(&self, view: u64) {
        let mut world = self.world.lock().unwrap();
        world.note(self.id, &format!("serves view {view}"));
        let epoch = world.node(self.id).epoch;
        let members = world.epochs.members_of(epoch).unwrap_or_default().to_vec();
        let found = world.checker.serves(self.id, (epoch, view), &members);
        drop(world);
        self.noted(found);
    }

    fn stopped(&self) {
        self.world.lock().unwrap().note(self.id, "stopped");
    }

    fn outcome(&self, at: Lsn, record: &[u8], kept: Option<bool>) {
        self.world.lock().unwrap().checker.outcome(self.id, at.0, record.to_vec(), kept);
    }

    fn event(&self, event: &ReplicaEvent) {
        let mut world = self.world.lock().unwrap();
        world.note(self.id, &format!("{event:?}"));
        let found = match event {
            ReplicaEvent::ViewChanged { .. } => {
                world.recovered(self.id);
                Ok(())
            }
            ReplicaEvent::Removed => {
                world.removed(self.id);
                Ok(())
            }
            ReplicaEvent::Recovering | ReplicaEvent::Recovered { .. } | ReplicaEvent::Reconfigured { .. } => Ok(()),
            ReplicaEvent::FrameRefused { from, why } => Err(format!("replica {} refused a frame from {}: {why}", self.id.0, from.0)),
            ReplicaEvent::AppendRefused => Err(format!("replica {} refused an append while serving", self.id.0)),
            ReplicaEvent::Foreign { at } => Err(format!("replica {} was refused, its log another group's from {}", self.id.0, at.0)),
        };
        if let Err(why) = found {
            world.fail(&why);
        }
    }
    fn installed(&self, at: Lsn) {
        let mut world = self.world.lock().unwrap();
        world.note(self.id, &format!("installed a state transfer holding through {}", at.0));
        world.report.transfers += 1;
    }

    fn fetching(&self, from: ReplicaId) {
        self.world.lock().unwrap().note(self.id, &format!("fetching the state of replica {}", from.0));
    }

    fn answering(&self, from: ReplicaId) {
        self.world.lock().unwrap().note(self.id, &format!("answering a state transfer's request from replica {}", from.0));
    }

    fn epoch(&self, epoch: u64, configuration: &Configuration) {
        let members: Vec<u32> = configuration.iter().map(|m| m.id.0).collect();
        let mut world = self.world.lock().unwrap();
        world.note(self.id, &format!("in epoch {epoch} of {members:?}"));
        if let Err(why) = world.entered(self.id, epoch, configuration) {
            world.fail(&why);
        }
    }
}

/// The watch of replica `id` in `world`.
pub fn watch(world: &Arc<Mutex<World>>, id: ReplicaId) -> SimWatch {
    SimWatch { id, world: Arc::clone(world) }
}

/// A journal handle on `disk`, replica `id`'s in `world`.
pub fn journal(disk: Arc<Mutex<Disk>>, world: &Arc<Mutex<World>>, id: ReplicaId) -> SimJournal {
    SimJournal { disk, id, world: Arc::clone(world) }
}
