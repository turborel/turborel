//! \[EXTENSION\] A node of a replica group (RULES.md D57). This is the
//! server's part of replication, which joins the replication crate's driver
//! to the network. A database is replicated if its node's settings say so,
//! by REPLICATION.REPLICA, the node's number among REPLICATION.MEMBERS.
//!
//! Before the database is opened, `prepare` gives it the group's log
//! storage (`GroupLogs::in_files`), with its journal in the directory's
//! `log/`. The storage is over a driver of Viewstamped Replication joined
//! to the transport of `replication/net.rs`. Once the database is opened to
//! follow (`Database::open_following`), `Prepared::start` joins the driver
//! to it. It runs the driver as the database's jobs `turborel-replica`,
//! `turborel-replica-apply` and `turborel-replica-sync` (`DriverJob`,
//! RULES.md D1425, D1635). It has the
//! transport listen and link to the other members, secured by the
//! certificate the node presents to them (`replication/member_tls.rs`), and
//! registers INFORMATION_SCHEMA.REPLICAS (`replication/shown.rs`).
//!
//! What the consensus and the transport do is told as `Event::Replica`
//! (`Telling`). The database serves as its replica does. As primary of a
//! view it takes changes, and as backup it serves reads alone (SQLCODE
//! -917).
//!
//! The node keeps REPLICATION.RETAIN_BYTES of the group's log
//! (`Retention`), so a backup behind by less catches up from the log, and
//! one behind by more by a state transfer staged in the directory's
//! `transfer/`. A replica whose journal holds nothing recovers from the
//! group (`Vr::restart`), and a reconfiguration changes the members linked
//! (`Links::reconfigured`). A new member may be seeded from a backup and
//! the archive first (`seed`, RULES.md D1492). A database opened as itself
//! is made a group of one in place by ALTER DATABASE REPLICATION MEMBERS
//! (`grouped.rs`, RULES.md D2930).
//!
//! A request an offline command left in the directory is taken up as the
//! node starts (`replication/staged.rs`). An owner recovery is asked of the
//! primary (`replication/owner.rs`, RULES.md D2910), and a member taken out
//! starts as a new group of one (`Vr::taken_out`, RULES.md D2914).

mod grouped;
mod member_tls;
mod net;
pub mod outcome;
mod owner;
mod parts;
mod ranged;
mod shown;
mod spans;
pub mod staged;
#[cfg(test)]
mod tests;
mod wholes;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::db::backup::SeedOptions;
use turborel::db::{Database, LogStorage, OpenedLog, Standby, StorePlace};
use turborel::diagnostics::{Event, ReplicaChange};
use turborel::disk::io::OsFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{FileLogOptions, Log, Lsn};
use turborel_replication::driver::Retention;
use turborel_replication::driver::{Blocking, Inbox, StateRefusal, Ticks, Watch};
use turborel_replication::plugin::{Plugged, plugged};
use turborel_replication::{
    Configuration, Driver, DriverJob, GroupLogs, Joined, Make, Member, PageDifferences, ReplicaEvent, ReplicaId, StateTransfer, Vr,
    VrOptions, nonce, seed_member,
};

pub use self::grouped::{GROUPING, Keep, adopt, adopt_named, offer_grouping};
use self::member_tls::{PRESENTED, Security};
pub use self::net::{
    Ask, Asking, Hub, LINK_RATE, LinkSeen, SERVICE_HELLO, Serve, TcpTransport, client_tls, link_bytes_at, members_of, own_certificate,
};
pub use self::ranged::RangeParts;
pub(crate) use self::shown::role_of;
pub use self::shown::{Links, Replicas};
pub use self::spans::Spanning;
use crate::settings::seeding::{SEED_ARCHIVE, SEED_BACKUP};
use crate::settings::{self, LINK_BYTES, LISTEN, MEMBERS, REPLICA, RETAIN_BYTES, TICK_MS};
pub use turborel_replication::JOURNAL;

/// An error of the node's own (SQLCODE -910).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D57: {why}"))
}

/// \[EXTENSION\] A node prepared. Its database is given the group's log
/// storage, to be opened to follow and then started.
pub struct Prepared {
    logs: Arc<GroupLogs>,
    transport: Arc<TcpTransport>,
    links: Arc<Links>,
    tick: Duration,
    /// \[EXTENSION\] The parts its host plug-ins serve (RULES.md D270),
    /// and where its frames arrive.
    plugged: (Plugged, Arc<Inbox>),
    /// \[DESIGN\] Its directory, and, if it was asked to start as a new
    /// group of one, the epoch it entered so, once its consensus is made
    /// (RULES.md D2914).
    dir: (PathBuf, Option<Entered>),
}

/// \[DESIGN\] The epoch a node taken out entered, once its consensus is
/// made, if it entered one (RULES.md D2914).
type Entered = Arc<Mutex<Option<u64>>>;

/// \[EXTENSION\] A node started, its driver running as its database's
/// jobs and its transport serving.
pub struct Replication {
    driver: Arc<Driver>,
    transport: Arc<TcpTransport>,
    /// \[DESIGN\] Its asks for runs of whole graphs (RULES.md D1584), and
    /// what takes up the requests staged in its directory (RULES.md D2910,
    /// D2914).
    asks: Vec<tokio::task::JoinHandle<()>>,
    /// The time between its consensus's ticks (REPLICATION.TICK_MS).
    tick: Duration,
    /// Its directory, where it leaves the mark of a clean stop.
    dir: PathBuf,
}

/// The group's log storage, shared with the node that made it.
struct Shared(Arc<GroupLogs>);

impl LogStorage for Shared {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn open(&self, place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        self.0.open(place)
    }
    fn exists(&self, place: &StorePlace<'_>) -> Result<bool> {
        self.0.exists(place)
    }
    fn create(&self, place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        self.0.create(place)
    }
}

/// What the driver tells, told as the database's events and kept for
/// REPLICAS. It is called with the driver's lock held, so it tells the sink
/// and calls nothing of the driver's (R-ERR-4).
struct Telling {
    db: Database,
    links: Arc<Links>,
}

impl Watch for Telling {
    fn committed(&self, _window: (Lsn, Lsn), _log: &[turborel_replication::Record]) {}

    fn serving(&self, view: u64) {
        self.db.tell(&Event::Replica { change: ReplicaChange::Serving { view } });
    }

    fn stopped(&self) {
        self.db.tell(&Event::Replica { change: ReplicaChange::Stopped });
    }

    fn outcome(&self, _at: Lsn, _record: &[u8], _kept: Option<bool>) {}

    fn installed(&self, at: Lsn) {
        self.db.tell(&Event::Replica { change: ReplicaChange::StateInstalled { position: at.0 } });
    }

    fn refused(&self, member: ReplicaId, refusal: &StateRefusal) {
        self.db.tell(&Event::Replica { change: ReplicaChange::StateRefused { member: member.0, why: refusal_text(refusal) } });
    }

    fn transfer_refused(&self, from: ReplicaId, bytes: u64, needs: u64) {
        self.db.tell(&Event::Replica { change: ReplicaChange::TransferRefused { from: from.0, bytes, needs } });
    }

    fn serve_waits(&self, view: u64, holds: Lsn, op: Lsn) {
        self.db.tell(&Event::Replica { change: ReplicaChange::ServeWaits { view, holds: holds.0, op: op.0 } });
    }

    /// The epoch, as the replica opens, which the links show. A
    /// reconfiguration tells it as an event too.
    fn epoch(&self, epoch: u64, configuration: &Configuration) {
        self.links.reconfigured(epoch, configuration);
    }

    fn event(&self, event: &ReplicaEvent) {
        let change = match event {
            ReplicaEvent::ViewChanged { view, primary } => {
                self.links.entered(*view, *primary);
                ReplicaChange::ViewChanged { view: *view, primary: primary.0 }
            }
            ReplicaEvent::FrameRefused { from, why } => ReplicaChange::FrameRefused { from: from.0, why: why.clone() },
            ReplicaEvent::AppendRefused => ReplicaChange::AppendRefused,
            ReplicaEvent::Recovering => ReplicaChange::Recovering,
            ReplicaEvent::Recovered { view, from } => ReplicaChange::Recovered { view: *view, from: from.0 },
            ReplicaEvent::Reconfigured { epoch, configuration } => {
                self.links.reconfigured(*epoch, configuration);
                ReplicaChange::EpochEntered { epoch: *epoch, members: members_text(configuration) }
            }
            ReplicaEvent::Removed => ReplicaChange::Removed,
            ReplicaEvent::Foreign { at } => ReplicaChange::Foreign { position: at.0 },
        };
        self.db.tell(&Event::Replica { change });
    }
}

/// \[EXTENSION\] Why a state transfer was refused, as its event tells it
/// (RULES.md D3624).
fn refusal_text(refusal: &StateRefusal) -> String {
    match refusal {
        StateRefusal::Behind { through, first } => {
            format!("behind: its export's records end at {}, before its log begins after {}", through.0, first.0)
        }
        StateRefusal::NotWhole { why } => format!("not whole: {why}"),
        StateRefusal::Before { through, first } => {
            format!("before: the export's records end at {}, before this log begins after {}", through.0, first.0)
        }
    }
}

/// \[EXTENSION\] Whether `db`'s settings make it a replica, as
/// REPLICATION.REPLICA is not 0.
pub fn replicated(db: &Database) -> bool {
    settings::count(db, REPLICA) > 0
}

/// \[EXTENSION\] Whether a replica reads the setting `name` before its
/// database is opened, though it is not read as the database opens. These
/// are the files it presents to the other members and verifies them by
/// (`member_tls.rs`, RULES.md D1625), and the groups its links agree keys
/// by (RULES.md D2757), which are taken again as they change.
pub fn read_before_open(name: &str) -> bool {
    PRESENTED.iter().any(|presented| name.eq_ignore_ascii_case(presented))
}

/// \[EXTENSION\] Prepares `db` as the replica its settings name
/// (`replicated`), before it is opened from its files in `dir`. Its log
/// storage becomes the group's, with a state transfer staged in `dir`'s
/// `transfer/`. A replica of a `new_group` is made normal at once if the
/// database is created in `dir`, and otherwise made from its journal
/// (`GroupLogs::in_files`). A new member's `dir` is first seeded from a
/// backup, if its settings say (`seed`). It is none if `db` is not
/// replicated.
///
/// # Errors
///
/// SQLCODE -910 if the settings are wrong, as the node is no member, a
/// member is malformed, or TLS's files are not named, or one of
/// REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY is set without the
/// other. SQLCODE -915 if TLS's files cannot be taken, or the certificate a
/// member presents lacks serverAuth or clientAuth (RULES.md D1626).
/// Otherwise as `Database::set_log_storage` fails.
pub fn prepare(db: &Database, dir: &Path, new_group: bool) -> Result<Option<Prepared>> {
    if !replicated(db) {
        return Ok(None);
    }
    let me = ReplicaId(u32::try_from(settings::count(db, REPLICA)).unwrap_or(u32::MAX));
    let members = members_of(&settings::text(db, MEMBERS))?;
    let prepared = assemble(db, dir, (me, &members), new_group)?;
    db.set_log_storage(Box::new(Shared(Arc::clone(&prepared.logs))))?;
    Ok(Some(prepared))
}

/// \[EXTENSION\] The node `me` of `members` prepared as `prepare` prepares
/// one, its database not yet given the group's log storage (RULES.md D57,
/// D2933). A database made a group in place is given it as its log is
/// changed (`grouped.rs`).
fn assemble(db: &Database, dir: &Path, (me, members): (ReplicaId, &BTreeMap<ReplicaId, String>), new_group: bool) -> Result<Prepared> {
    let own =
        members.get(&me).cloned().ok_or_else(|| refused(&format!("REPLICATION.REPLICA {} is no member of REPLICATION.MEMBERS", me.0)))?;
    let listen = Some(settings::text(db, LISTEN)).filter(|l| !l.is_empty()).unwrap_or_else(|| own.clone());
    let tick = Duration::from_millis(u64::try_from(settings::count(db, TICK_MS)).unwrap_or(u64::MAX));
    let inbox = Arc::new(Inbox::default());
    let links = Arc::new(Links::new(me, members));
    let transport =
        Arc::new(TcpTransport::new((me, members.clone()), (listen, tick), Security::of(db)?, (Arc::clone(&inbox), Arc::clone(&links)))?);
    transport.remember();
    let alone = staged::asked_alone(&db.file_system()?, dir)?.then(|| Member { id: me, address: own.clone() });
    let (make, entered) = made(alone);
    let configuration: Vec<Member> = members.iter().map(|(&id, address)| Member { id, address: address.clone() }).collect();
    let plugs = plugged(db, dir, (&configuration, me))?;
    if entered.is_some() && plugs.any() {
        return Err(refused("a member whose replication plug-ins serve is not taken out as a group of one"));
    }
    seed(db, dir, (new_group, plugs.journal.is_some()))?;
    let (sending, transfer) = parts_of(db, &plugs, &transport, dir)?;
    let joined = Joined {
        transport: sending,
        inbox: Arc::clone(&inbox),
        ticker: Arc::new(Ticks::every(tick)),
        wait: Arc::new(Blocking { most: tick }),
        watch: Arc::new(Telling { db: db.clone(), links: Arc::clone(&links) }),
        transfer,
    };
    let retention = Retention { bytes: u64::try_from(settings::count(db, RETAIN_BYTES)).unwrap_or(u64::MAX) };
    let make = plugs.make(make);
    let logs = GroupLogs::in_files(FileLogOptions::default(), (&configuration, me), make, (joined, retention), new_group);
    let logs = Arc::new(match plugs.journal.clone() {
        Some(journal) => logs.with_journal(journal),
        None => logs,
    });
    Ok(Prepared { logs, transport, links, tick, plugged: (plugs, inbox), dir: (dir.to_path_buf(), entered) })
}

/// What makes the node's consensus, and, for a node asked to start as a
/// new group of one, `alone`, the epoch it enters so. A new group's
/// replica is made normal in view 0 (`Vr::new`) as its database is
/// created. Any other is made from its journal, and recovers from the
/// group if that holds nothing. \[DESIGN\] A node taken out has its
/// journal's state made a group of it alone first (`Vr::taken_out`). That
/// is done once, at the first making, so a consensus made again from the
/// journal later, as after a full disk, is made from what it holds then
/// (RULES.md D2915).
fn made(alone: Option<Member>) -> (Make, Option<Entered>) {
    let entered = alone.as_ref().map(|_| Entered::default());
    let (taking, told) = (Mutex::new(alone), entered.clone());
    let make: Make = Arc::new(move |of, replica, recovered| {
        let consensus: Box<dyn turborel_replication::Consensus> = match recovered {
            None => Box::new(Vr::new(of, replica, VrOptions::default())?),
            Some(mut held) => {
                let me = taking.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let (Some(me), Some(told)) = (me, &told) {
                    let epoch = Vr::taken_out(&mut held, &me)?;
                    *told.lock().unwrap_or_else(PoisonError::into_inner) = epoch;
                }
                Box::new(Vr::restart(of, replica, VrOptions::default(), held, nonce())?)
            }
        };
        Ok(consensus)
    });
    (make, entered)
}

/// \[EXTENSION\] Seeds a new member's directory `dir` from the backup and
/// archive REPLICATION.SEED_BACKUP and REPLICATION.SEED_ARCHIVE name, if
/// the first is set and `dir` is not there yet (RULES.md D1492). It is
/// refused for a node making a new group, or whose journal a host plug-in
/// serves, which the seed does not reach.
fn seed(db: &Database, dir: &Path, (new_group, plugin_journal): (bool, bool)) -> Result<()> {
    let backup = settings::text(db, SEED_BACKUP);
    if backup.is_empty() || db.file_system()?.exists(dir)? {
        return Ok(());
    }
    if new_group || plugin_journal {
        return Err(refused("REPLICATION.SEED_BACKUP seeds a member joining a group that runs, its journal in its directory"));
    }
    let archive = Some(settings::text(db, SEED_ARCHIVE)).filter(|a| !a.is_empty());
    let options = SeedOptions { dir: dir.to_path_buf(), location: backup, archive };
    let report = seed_member(db, &options, FileLogOptions::default())?;
    db.tell(&Event::Replica { change: ReplicaChange::Seeded { backup: report.backup, position: report.last.0 } });
    Ok(())
}

/// \[EXTENSION\] The bytes each link of `db`'s node holds
/// (REPLICATION.LINK_BYTES), or, if it is 0, what a link at `LINK_RATE`
/// carries between two heartbeats at its REPLICATION.TICK_MS (RULES.md
/// D3921).
pub fn link_bytes(db: &Database) -> usize {
    match settings::count(db, LINK_BYTES) {
        0 => link_bytes_at(Duration::from_millis(u64::try_from(settings::count(db, TICK_MS)).unwrap_or(u64::MAX))),
        bytes => bytes,
    }
}

/// Its transport, and its state transfer.
type Parts = (Arc<dyn turborel_replication::Transport>, Arc<dyn StateTransfer>);

/// \[EXTENSION\] The transport and state transfer of a node. They are its
/// host plug-ins' where those serve them (RULES.md D270), and otherwise TCP
/// and the differences of pages, staged where `db`'s STORAGE.MAX_BYTES
/// counts and bounds them (RULES.md D3423).
///
/// # Errors
///
/// SQLCODE -910 if `db` is closed.
fn parts_of(db: &Database, plugs: &Plugged, tcp: &Arc<TcpTransport>, dir: &Path) -> Result<Parts> {
    let sending: Arc<dyn turborel_replication::Transport> = match &plugs.transport {
        Some(plugin) => Arc::<turborel_replication::plugin::PluginTransport>::clone(plugin),
        None => Arc::<TcpTransport>::clone(tcp),
    };
    let transfer: Arc<dyn StateTransfer> = match &plugs.transfer {
        Some(plugin) => Arc::<turborel_replication::plugin::PluginTransfer>::clone(plugin),
        None => Arc::new(PageDifferences::new(db.staging_file_system(Arc::new(OsFileSystem))?, dir)),
    };
    Ok((sending, transfer))
}

impl Prepared {
    /// \[EXTENSION\] Starts the node, its database opened to follow and
    /// holding the log through `holds` (`Database::open_following`). The
    /// driver is joined to it and run as its jobs, the transport serves on
    /// `runtime`, and REPLICAS is registered.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database was not opened, and -915 if the
    /// transport cannot listen. Otherwise as the driver, the job or the
    /// table fails.
    pub fn start(self, db: &Database, runtime: &Handle, holds: Lsn) -> Result<Replication> {
        let driver = self.logs.driver().ok_or_else(|| refused("the database was not opened from its files"))?;
        let (plugs, inbox) = &self.plugged;
        if let Some(transport) = &plugs.transport {
            driver.pump_with(transport.pump(Arc::clone(inbox)));
        }
        if plugs.any() {
            // A dead replication plug-in stops the node, as any host
            // plug-in's failure does (RULES.md D270).
            let stopping = db.clone();
            driver.on_halt(Arc::new(move |why| {
                // Stopping a database already closed has nothing to stop.
                let _closed = stopping.stop_node(&why.msg);
            }));
        }
        // What the driver and its inbox hold is counted against the
        // database's budget (RULES.md D3305, D3308).
        let budget = db.memory_budget()?;
        driver.count_in(&budget)?;
        inbox.count_in(&budget)?;
        // An owner recovery staged notes the owner's verifier the member
        // held as it stopped, before it catches up (RULES.md D3560).
        owner::note(db, (&db.file_system()?, &self.dir.0))?;
        // [DESIGN] RULES.md D4144. A member that stopped cleanly holds all
        // it served, so its replica made again is not held as it rejoins.
        // The mark is taken first, so a crash after leaves none.
        let fs = db.file_system()?;
        if staged::read(&fs, &self.dir.0, staged::CLOSED_MARK)?.is_some() {
            staged::remove(&fs, &self.dir.0, staged::CLOSED_MARK)?;
            driver.opened_clean();
        }
        driver.join(holds)?;
        // A driver whose journal failed, as of a full disk, is started
        // again from its files (RULES.md D1429); one of host plug-ins
        // stops its node instead.
        let job = match self.logs.remake().filter(|_| !plugs.any()) {
            Some(remake) => DriverJob::restarting(db, &driver, self.tick, remake)?,
            None => DriverJob::add(db, &driver, self.tick)?,
        };
        self.transport.serve(runtime, db, db.job_asker(job))?;
        // [EXTENSION] Queries' parts spread over the members linked (RULES.md D1515).
        let parts = parts::Parts::new(Arc::clone(&self.transport), Arc::clone(&self.links), runtime.clone(), parts::Timing::of(self.tick));
        db.set_spreader(Some(Arc::new(parts)))?;
        db.register_system_table(Box::new(Replicas(Arc::clone(&self.links), Arc::clone(&driver))))?;
        db.request_job(job, Duration::ZERO);
        let timing = parts::Timing::of(self.tick);
        let mut asks =
            vec![wholes::ask(runtime, db.clone(), (Arc::clone(&self.transport), Arc::clone(&self.links)), (self.tick, timing.lost()))];
        let (dir, entered) = self.dir;
        let linked = (Arc::clone(&self.transport), Arc::clone(&self.links), Arc::clone(&driver));
        asks.extend(owner::ask(runtime, (db.clone(), dir.clone()), linked, (self.tick, timing.lost()))?);
        asks.extend(entered.map(|entered| taken_out(runtime, (db.clone(), dir.clone()), (&driver, self.tick), entered)));
        Ok(Replication { driver, transport: self.transport, asks, tick: self.tick, dir })
    }
}

impl Replication {
    /// \[EXTENSION\] Its driver.
    pub fn driver(&self) -> &Arc<Driver> {
        &self.driver
    }

    /// \[EXTENSION\] The time between its consensus's ticks, at which its
    /// driver turns (REPLICATION.TICK_MS).
    pub fn tick(&self) -> Duration {
        self.tick
    }

    /// \[EXTENSION\] Its transport.
    pub fn transport(&self) -> &Arc<TcpTransport> {
        &self.transport
    }

    /// \[EXTENSION\] Stops the node before `db`, its database, closes. A
    /// primary first archives every durable record not yet archived, while
    /// its log is still its group's, as a clean close does (RULES.md
    /// D4152). Its transport is ended, its driver halted, and the database
    /// deposed, so it serves no more and closes as a replica's does,
    /// logging nothing (`Database::close`). The database's work in flight on the driver's
    /// `turborel-replica-apply` job is waited for first (`Driver::settle`,
    /// RULES.md D1225, D1425). A promotion, a replay or an opening again
    /// that ended after the database was deposed would leave it serving or
    /// following. Its close would then ask the halted log for a checkpoint
    /// and fail.
    ///
    /// # Errors
    ///
    /// `Standby::depose`'s.
    pub fn stop(&self, db: &Database) -> Result<()> {
        db.archive_at_stop();
        self.transport.stop();
        self.asks.iter().for_each(tokio::task::JoinHandle::abort);
        // [DESIGN] RULES.md D4144. Its journal made durable through all its
        // database served, the clean stop is marked. Failing, it is not, and
        // it is held as it rejoins.
        if self.driver.closed_clean().is_ok() {
            db.file_system().and_then(|fs| staged::write(&fs, &self.dir, (staged::CLOSED_MARK, b"".as_slice())))?;
        }
        self.driver.settle(refused("the node stopped"));
        // Its queries' parts spread no more.
        db.set_spreader(None)?;
        db.depose()
    }
}

/// \[DESIGN\] Once the node taken out serves, as a group of one, removes
/// the request in `dir` that asked it, and tells the epoch it `entered`, if
/// it entered one (RULES.md D2914, D2915). Its state of the new epoch was
/// written before it served, as a view change writes it, so a crash after
/// leaves it a group of one.
/// It looks once a `tick`, as its driver begins to serve only at a turn,
/// and a turn comes each tick (RULES.md D3923).
fn taken_out(
    runtime: &Handle,
    (db, dir): (Database, PathBuf),
    (driver, tick): (&Arc<Driver>, Duration),
    entered: Entered,
) -> tokio::task::JoinHandle<()> {
    let driver = Arc::clone(driver);
    runtime.spawn(async move {
        while driver.serving().is_none() {
            if driver.failed().is_some() {
                return;
            }
            tokio::time::sleep(tick).await;
        }
        let removed = db.file_system().and_then(|fs| staged::remove(&fs, &dir, staged::ALONE_REQUEST));
        if let Err(e) = removed {
            db.tell(&Event::Failed(e));
            return;
        }
        let epoch = *entered.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(epoch) = epoch {
            db.tell(&Event::Replica { change: ReplicaChange::TakenOut { epoch } });
        }
    })
}

/// `configuration` as REPLICATION.MEMBERS names it, `number=host:port`
/// separated by commas.
fn members_text(configuration: &[Member]) -> String {
    configuration.iter().map(|m| format!("{}={}", m.id.0, m.address)).collect::<Vec<_>>().join(",")
}
