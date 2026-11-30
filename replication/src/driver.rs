//! \[EXTENSION\] The driver of a replica (RULES.md D55, D57). It is
//! content-blind. It joins a [`Consensus`], a [`Journal`], a [`Transport`]
//! and the core's `Standby` seam of the replica's database, and carries
//! out the consensus's outputs in order as the crate's contract says.
//!
//! It is a struct stepped without threads. A turn (`Driver::turn`) takes
//! the frames arrived (`Inbox`), the ticks due (`Ticker`) and the journal
//! writes made durable, and steps the consensus with each. Each frame is
//! stepped after the ticks due before it arrived (D1423). Then the turn
//! carries out what the consensus asked of the database, in order.
//! Records delivered are replayed. A role promotes the database over the
//! driver's log (`GroupLog`), or deposes it and opens it again in place,
//! and the position it then holds the log through is told back
//! (`Input::Opened`). Two jobs of the thread manager run the two halves
//! apart (`DriverJob`, D1425), and the simulator of
//! `turborel-test-support` calls the whole turn.
//!
//! \[EXTENSION\] A state transfer (RULES.md D57, `transfer.rs`) crosses in
//! frames the driver tells from the consensus's by their first byte, as
//! does each member's report of its room (`room.rs`, RULES.md D1483). A
//! request from a replica fetching is answered out of this database's
//! export. The export is taken as the first request comes, and let go once
//! none comes for a while, the database is deposed, or a transfer is
//! installed. The answers to this replica's own fetch, begun as the
//! consensus asks (`Output::FetchState`), are taken until the export is
//! whole. Then the consensus is told the position (`Input::Installed`),
//! and the journal is made durable with the export's records before the
//! database installs it (`Standby::import`). `driver/transfer.rs` has the
//! steps.
//!
//! The database's own calls come through its log. An append steps the
//! consensus, and a sync waits (`Wait`) until the consensus commits the
//! position, or the service it was appended in ends, the commit then in
//! doubt (RULES.md D25). What the database is asked to do is carried out
//! with no lock held, as it calls back through its log (RULES.md
//! R-ERR-4). A thread carrying it out that waits on a sync, as a
//! promotion syncing its abort records does, moves the inputs on itself.

mod effects;
mod job;
mod lags;
mod log;
mod reads;
mod restart;
mod room;
mod seams;
mod transfer;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::Duration;

use turborel::db::Standby;
use turborel::error::{Code, Result, SqlError};
use turborel::log::marks::{ByteMarks, place};

use self::effects::Effect;
pub use self::job::{APPLY_LABEL, DriverJob, JOB_LABEL};
pub use self::lags::Lag;
pub use self::log::{GroupLog, GroupLogs, Joined, Make, OpenJournal, Retention};
use self::reads::{Gate, Reads};
pub use self::restart::Remake;
pub use self::room::ROOM;
use self::room::Rooms;
pub use self::seams::{Arrived, Blocking, Inbox, Ticker, Ticks, Unwatched, Wait, Watch};
use self::transfer::Served;
use crate::transfer::{ANSWER, Fetching, REQUEST, StateTransfer};
use crate::{Consensus, HandOver, Input, Journal, Lsn, Output, ReplicaId, Role, Transport, misuse};

/// \[EXTENSION\] What a driver is made of.
pub struct Parts {
    /// The replica's consensus, new or made again from its journal.
    pub consensus: Box<dyn Consensus>,
    /// Its journal.
    pub journal: Box<dyn Journal>,
    /// The position before the first record its journal holds, those
    /// through it let go by retention (`Recovered::first`).
    pub first: Lsn,
    /// The records its journal holds, from the position after `first` on.
    pub records: Vec<Vec<u8>>,
    /// \[EXTENSION\] Through where its database was given the records
    /// committed, as its journal recorded it (`Recovered::delivered`,
    /// RULES.md D1413).
    pub delivered: Lsn,
    /// \[EXTENSION\] How many bytes of records before the database's last
    /// checkpoint the journal keeps at least (RULES.md D57, log retention).
    /// A backup behind by less catches up from the log, and by more from a
    /// state transfer.
    pub retain_bytes: u64,
    /// What sends its frames.
    pub transport: Arc<dyn Transport>,
    /// Where its frames arrive.
    pub inbox: Arc<Inbox>,
    /// How its time passes.
    pub ticker: Arc<dyn Ticker>,
    /// How a sync of its log waits.
    pub wait: Arc<dyn Wait>,
    /// What it tells of what it does.
    pub watch: Arc<dyn Watch>,
    /// \[EXTENSION\] How a state transfer crosses to it, or from it.
    pub transfer: Arc<dyn StateTransfer>,
}

/// \[EXTENSION\] A replica's driver, as the module's documentation
/// describes.
pub struct Driver {
    core: Mutex<Core>,
    /// Signalled as the driver moves on.
    changed: Condvar,
    inbox: Arc<Inbox>,
    ticker: Arc<dyn Ticker>,
    wait: Arc<dyn Wait>,
    /// The thread carrying out what the database is asked, while one is.
    applying: Mutex<Option<ThreadId>>,
    /// Signalled as a thread ends carrying out what the database is asked.
    applied: Condvar,
    durable: bool,
    /// \[EXTENSION\] What brings its frames in first each turn, a plug-in
    /// transport's (RULES.md D271), if one does.
    pump: Mutex<Option<Pump>>,
    /// \[EXTENSION\] Who is told as it fails, the node's stop (RULES.md
    /// D270), if one asked.
    told: Mutex<Option<Halted>>,
    /// \[DESIGN\] What its database's reads ask (RULES.md D1417).
    reads: Arc<Reads>,
}

/// \[EXTENSION\] What brings a driver's frames into its inbox as it turns.
pub type Pump = Arc<dyn Fn() -> Result<()> + Send + Sync>;
/// \[EXTENSION\] What is told, with the error, as a driver fails.
pub type Halted = Arc<dyn Fn(&SqlError) + Send + Sync>;

/// The consensus, its journal and transport, and what the driver keeps.
struct Core {
    consensus: Box<dyn Consensus>,
    journal: Box<dyn Journal>,
    transport: Arc<dyn Transport>,
    watch: Arc<dyn Watch>,
    /// The position before the first record of the log held. Those through
    /// it were let go by retention.
    first: Lsn,
    /// The log, the record at position n at index n − first − 1.
    records: Vec<Vec<u8>>,
    /// Their bytes, by the same index (RULES.md D1231).
    marks: ByteMarks,
    /// The bytes of records kept before a checkpoint at least.
    retain_bytes: u64,
    /// Through where the consensus said the log is committed, serving.
    committed: Lsn,
    /// The view the consensus serves as primary of, if it does.
    serving: Option<u64>,
    /// The first position of its service. A sync of one before, not
    /// committed, is of a service ended.
    service_start: Lsn,
    /// Whether the database serves, promoted in this service.
    promoted: bool,
    /// The records it appended in its service, not yet committed.
    own: BTreeMap<u64, Vec<u8>>,
    /// Those of a service ended, in doubt until an outcome.
    doubted: BTreeMap<u64, Vec<u8>>,
    pending: VecDeque<Effect>,
    /// Through where the database holds the log.
    holds: Lsn,
    /// Through where the records the database was given are committed,
    /// all held, which it recovers through, opened again (`Log::committed`,
    /// RULES.md D1413).
    delivered: Lsn,
    /// The position the last append was given, if one was.
    assigned: Option<Lsn>,
    /// \[EXTENSION\] How a state transfer crosses (RULES.md D57).
    transfer: Arc<dyn StateTransfer>,
    /// The state transfer being fetched, from which replica.
    fetching: Option<(ReplicaId, Box<dyn Fetching>)>,
    /// The export served to the replicas fetching the state, numbered,
    /// with the ticks since it was last asked of.
    source: Option<Served>,
    /// The exports taken to serve, counted.
    exports: u64,
    /// Its failure, after which it takes nothing, because the consensus
    /// counted on what failed.
    failed: Option<SqlError>,
    /// \[EXTENSION\] Whether the database is retired, its replica removed.
    /// A state transfer fetched is not installed in it.
    retired: bool,
    /// \[DESIGN\] Whether the consensus told its replica removed before its
    /// database was retired. The removal is told once it is (RULES.md D1431).
    removal_untold: bool,
    /// \[DESIGN\] What its reads are confirmed by (`driver/reads.rs`).
    gate: Gate,
    /// \[EXTENSION\] The members' lags measured (`driver/lags.rs`).
    lags: lags::Lags,
    /// \[DESIGN\] The room its members told (`driver/room.rs`).
    rooms: Rooms,
    /// \[EXTENSION\] What became of the hand-over last asked, until taken.
    handed: Option<HandOver>,
}

impl Driver {
    /// \[EXTENSION\] A driver of `parts`, not yet joined to its database.
    pub fn new(parts: Parts) -> Arc<Driver> {
        let durable = parts.journal.durable();
        let reads = Arc::new(Reads::new());
        let core = Core {
            consensus: parts.consensus,
            journal: parts.journal,
            transport: parts.transport,
            watch: parts.watch,
            first: parts.first,
            marks: ByteMarks::of(parts.records.iter().map(Vec::as_slice)),
            records: parts.records,
            retain_bytes: parts.retain_bytes,
            committed: Lsn(0),
            serving: None,
            service_start: Lsn(0),
            promoted: false,
            own: BTreeMap::new(),
            doubted: BTreeMap::new(),
            pending: VecDeque::new(),
            holds: Lsn(0),
            delivered: parts.delivered,
            assigned: None,
            transfer: parts.transfer,
            fetching: None,
            source: None,
            exports: 0,
            failed: None,
            retired: false,
            removal_untold: false,
            gate: Gate::new(Arc::clone(&reads)),
            lags: lags::Lags::default(),
            rooms: Rooms::new(crate::nonce()),
            handed: None,
        };
        let applying = Mutex::new(None);
        Arc::new(Driver {
            core: Mutex::new(core),
            changed: Condvar::new(),
            inbox: parts.inbox,
            ticker: parts.ticker,
            wait: parts.wait,
            applying,
            applied: Condvar::new(),
            durable,
            pump: Mutex::new(None),
            told: Mutex::new(None),
            reads,
        })
    }

    /// \[EXTENSION\] Joins its database, opened from its files, which holds
    /// the log through `holds` (`Database::open_following`).
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's.
    pub fn join(&self, holds: Lsn) -> Result<()> {
        let mut core = self.core()?;
        core.holds = holds;
        core.step(Input::Opened(holds))?;
        drop(core);
        self.changed.notify_all();
        Ok(())
    }

    /// \[EXTENSION\] One turn, the inputs moved on (`move_on`) and then what
    /// the database `db` is asked carried out (`carry_out`). A driver's
    /// jobs take the two apart, each on its own thread (`DriverJob`,
    /// RULES.md D1425).
    ///
    /// # Errors
    ///
    /// The driver's failure. That is its journal's or transport's, or the
    /// database's replay, promotion while it serves, or opening again. The
    /// driver then takes nothing.
    pub fn turn(self: &Arc<Self>, db: &dyn Standby) -> Result<()> {
        self.share_room(db);
        self.move_on()?;
        self.carry_out(db)
    }

    /// \[EXTENSION\] Has `pump` called first in each step of its inputs, as
    /// a plug-in transport brings its frames into the inbox (RULES.md
    /// D271). Its failure halts the driver.
    pub fn pump_with(&self, pump: Pump) {
        *self.pump.lock().unwrap_or_else(PoisonError::into_inner) = Some(pump);
    }

    /// \[EXTENSION\] Has `told` called, once, as a turn fails and the
    /// driver halts of it, never as it is halted from outside. A node whose
    /// replication is served by host plug-ins stops then (RULES.md D270,
    /// `Database::stop_node`).
    pub fn on_halt(&self, told: Halted) {
        *self.told.lock().unwrap_or_else(PoisonError::into_inner) = Some(told);
    }

    /// Halts of `e`, a turn's failure, telling who asked, once.
    fn fail_stop(&self, e: &SqlError) {
        self.halt(e.clone());
        let told = self.told.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(tell) = told {
            tell(e);
        }
    }

    /// \[EXTENSION\] The frames arrived, the ticks due and the journal's
    /// writes made durable, each stepping the consensus. Its outputs are
    /// carried out, but for what the database is asked, which waits for a
    /// turn. \[DESIGN\] Each frame is stepped after the ticks due before it
    /// arrived (RULES.md D1423). A replica that did not run for a while so
    /// counts its primary's silence from the last frame it heard, not from
    /// its pause.
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's or transport's.
    pub fn step_inputs(&self) -> Result<()> {
        let pump = self.pump.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(pump) = pump {
            self.core().map(drop)?;
            if let Err(e) = pump() {
                self.halt(e.clone());
                return Err(e);
            }
        }
        let mut core = self.core()?;
        for (from, frame, arrived) in self.inbox.take_arrived() {
            let early = self.ticker.take_before(arrived);
            self.reads.took(early);
            core.ticked(early)?;
            match frame.first() {
                Some(&REQUEST) => core.pending.push_back(Effect::Answer(from, frame)),
                Some(&ANSWER) => core.took_answer(from, &frame)?,
                Some(&ROOM) => core.rooms.heard(from, &frame),
                Some(_) | None => core.step(Input::Received { from, frame })?,
            }
        }
        let due = self.ticker.take();
        self.reads.took(due);
        core.ticked(due)?;
        core.answer()?;
        drop(core);
        self.changed.notify_all();
        Ok(())
    }

    /// \[EXTENSION\] Stops the driver. It takes nothing from now on, failing
    /// with `why`, as its replica stopped. What a turn in flight asked the
    /// database already is still carried out (`settle` waits for it).
    pub fn halt(&self, why: SqlError) {
        let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        core.failed.get_or_insert(why);
        core.serving = None;
        core.gate_reads();
        drop(core);
        self.changed.notify_all();
    }

    /// \[EXTENSION\] Its failure, if it failed.
    pub fn failed(&self) -> Option<SqlError> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner).failed.clone()
    }

    /// \[EXTENSION\] The view its database serves as primary of, promoted,
    /// if it does.
    pub fn serving(&self) -> Option<u64> {
        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        core.serving.filter(|_| core.promoted && core.failed.is_none())
    }

    /// \[EXTENSION\] Where its consensus stands, in words, for diagnostics
    /// (`Consensus::describe`).
    pub fn describe(&self) -> String {
        self.core.lock().unwrap_or_else(PoisonError::into_inner).consensus.describe()
    }

    /// \[EXTENSION\] Through where its database holds the log.
    pub fn holds(&self) -> Lsn {
        self.core.lock().unwrap_or_else(PoisonError::into_inner).holds
    }

    /// \[EXTENSION\] Through where the consensus has told it the log is
    /// committed, serving, so the syncs of its database are answered.
    pub fn committed(&self) -> Lsn {
        self.core.lock().unwrap_or_else(PoisonError::into_inner).committed
    }

    /// \[EXTENSION\] The log its database writes to, through this driver.
    pub fn log(self: &Arc<Self>) -> Arc<dyn turborel::log::Log> {
        Arc::new(GroupLog::of(Arc::clone(self)))
    }

    /// Its inbox.
    pub(crate) fn inbox(&self) -> &Inbox {
        &self.inbox
    }

    /// Whether this thread carries out what the database is asked.
    pub(crate) fn applying_here(&self) -> bool {
        *self.applying.lock().unwrap_or_else(PoisonError::into_inner) == Some(thread::current().id())
    }

    /// Waits up to `most` for the driver to move on.
    pub(crate) fn wait_changed(&self, most: Duration) {
        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.changed.wait_timeout(core, most).unwrap_or_else(PoisonError::into_inner));
    }

    /// The core, locked, unless the driver failed. Each step leaves it
    /// whole, so a lock poisoned by a panicking thread still guards it.
    fn core(&self) -> Result<MutexGuard<'_, Core>> {
        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        core.failed.clone().map_or(Ok(core), Err)
    }
}

impl Core {
    /// \[EXTENSION\] Sends `frame` to `to`. One to a replica the transport
    /// does not link, refused as no member's (SQLCODE -910), is dropped as
    /// one lost. Such a replica is of an epoch before, answered from outside
    /// the epoch, that no member of it knew (`vr/reconfigure.rs`).
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        self.transport.send(to, frame).or_else(|e| if e.code == Code::Api { Ok(()) } else { Err(e) })
    }

    /// Steps the consensus with `input`, and carries out what it answers. A
    /// failure is kept, after which the core takes nothing.
    fn step(&mut self, input: Input) -> Result<()> {
        self.gate.stepping(&input);
        let mut out = Vec::new();
        self.consensus.step(input, &mut out);
        if let Some(e) = self.consensus.failed() {
            self.failed = Some(e.clone());
            return Err(e);
        }
        for output in out {
            if let Err(e) = self.carry(output) {
                self.failed = Some(e.clone());
                return Err(e);
            }
        }
        self.gate_reads();
        Ok(())
    }

    /// Carries out `output`.
    fn carry(&mut self, output: Output) -> Result<()> {
        match output {
            Output::Assigned(at) => self.assigned = Some(at),
            Output::Persist { at, record } => {
                self.journal.persist(at, &record)?;
                let kept = self.index(at).ok_or_else(|| misuse("a record persisted at a position let go"))?;
                self.records.truncate(kept);
                self.marks.truncate(kept);
                self.marks.push(record.len());
                self.records.push(record);
            }
            Output::Truncate { after } => {
                self.journal.truncate(after)?;
                let kept = self.index(after).map_or(0, |n| n.saturating_add(1));
                self.records.truncate(kept);
                self.marks.truncate(kept);
            }
            Output::Retain { through } => self.retain(through)?,
            Output::PersistState(state) => self.journal.persist_state(&state)?,
            Output::Mark { at, mark } => self.journal.mark(at, &mark)?,
            Output::Reach(configuration) => self.transport.reconfigure(&configuration)?,
            Output::Epoch { epoch, configuration } => {
                self.transport.reconfigure(&configuration)?;
                self.watch.epoch(epoch, &configuration);
            }
            Output::Retire => self.pending.push_back(Effect::Retire),
            Output::Lease { ticks } => self.leased(ticks),
            Output::Send { to, frame } => self.send(to, &frame)?,
            Output::Committed(through) => self.commit(through)?,
            Output::Deliver { through } => {
                let held = self.index(through).map_or(0, |n| n.saturating_add(1)).min(self.records.len());
                self.watch.committed((self.first, through), self.records.get(..held).unwrap_or_default());
                self.pending.push_back(Effect::Deliver(through));
            }
            Output::Outcome { at, kept } => {
                let record = self.doubted.remove(&at.0).ok_or_else(|| misuse("an outcome of a record this replica did not append"))?;
                self.watch.outcome(at, &record, kept);
            }
            Output::Role(role) => self.role(role),
            Output::FetchState { from } => self.fetch_from(from)?,
            Output::HandOver(answer) => self.handed = Some(answer),
            Output::Event(event) => self.tell(&event),
        }
        Ok(())
    }

    /// `Committed(through)`, with the syncs through it answered.
    fn commit(&mut self, through: Lsn) -> Result<()> {
        self.committed = self.committed.max(through);
        // [DESIGN] A primary's database holds what it wrote, so it is given
        // what is committed through the last record held (RULES.md D1413).
        let delivered = through.min(self.op());
        if delivered > self.delivered {
            self.delivered = delivered;
            self.journal.delivered(delivered)?;
        }
        self.own.retain(|&at, _| at > through.0);
        let held = self.index(through).map_or(0, |n| n.saturating_add(1)).min(self.records.len());
        self.watch.committed((self.first, through), self.records.get(..held).unwrap_or_default());
        Ok(())
    }

    /// `Role`. A service begun has the database promoted. A service ended
    /// puts its records not committed in doubt, and has the database deposed.
    fn role(&mut self, role: Role) {
        match role {
            Role::Primary { view } => {
                self.serving = Some(view);
                self.service_start = position(self.first, self.records.len());
                self.committed = self.committed.max(Lsn(self.service_start.0.saturating_sub(1)));
                self.pending.push_back(Effect::Serve(view));
            }
            Role::Backup => {
                self.serving = None;
                self.doubted.append(&mut self.own);
                self.pending.push_back(Effect::Stop);
                // \[DESIGN\] Its reads refused at once, before a frame the
                // step sends next can let a later view serve (RULES.md D1490).
                self.gate_reads();
            }
        }
    }

    /// Makes the journal durable, and steps the consensus with a
    /// `Persisted` for each record it made so, until none is owed.
    fn answer(&mut self) -> Result<()> {
        loop {
            let durable = match self.journal.sync() {
                Ok(durable) => durable,
                Err(e) => {
                    self.failed = Some(e.clone());
                    return Err(e);
                }
            };
            if durable.is_empty() {
                return Ok(());
            }
            for at in durable {
                self.step(Input::Persisted(at))?;
            }
        }
    }
}

impl Core {
    /// The index among the records held of the record at `at`. It is none
    /// if `at` is let go. For the position after the last it is the index
    /// after the last.
    fn index(&self, at: Lsn) -> Option<usize> {
        usize::try_from(at.0.checked_sub(self.first.0)?.checked_sub(1)?).ok()
    }

    /// The op-number, the last position held.
    fn op(&self) -> Lsn {
        Lsn(self.first.0.saturating_add(u64::try_from(self.records.len()).unwrap_or(u64::MAX)))
    }

    /// The records through `through` let go, as the journal lets them go.
    fn retain(&mut self, through: Lsn) -> Result<()> {
        self.journal.retain(through)?;
        if through > self.first {
            let gone = self.index(through).map_or(self.records.len(), |n| n.saturating_add(1)).min(self.records.len());
            self.records.drain(..gone);
            self.marks.drain_front(gone);
            self.first = through;
        } else if through < self.first {
            // The log begun again before where it was let go. A state
            // transfer's records follow, none known given yet (RULES.md D1413).
            self.delivered = self.delivered.min(through);
            self.records.clear();
            self.marks.drain_front(self.marks.len());
            self.first = through;
        }
        Ok(())
    }

    /// The position after the last held, a log's end.
    fn end(&self) -> Lsn {
        position(self.first, self.records.len())
    }

    /// The bytes of the records held from `from` to `to`. Those let go
    /// before them count as before the first (RULES.md D1231).
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        let first = self.first.0.saturating_add(1);
        self.marks.between(place(first, from.0), place(first, to.0))
    }
}

/// The position of the record at `index` among the records held after
/// `first`.
fn position(first: Lsn, index: usize) -> Lsn {
    Lsn(first.0.saturating_add(u64::try_from(index).unwrap_or(u64::MAX)).saturating_add(1))
}

impl std::fmt::Debug for Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Driver").field("durable", &self.durable).finish_non_exhaustive()
    }
}
