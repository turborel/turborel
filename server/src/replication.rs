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
//! to it. It runs the driver as the database's jobs `turborel-replica` and
//! `turborel-replica-apply` (`DriverJob`, RULES.md D1425). It has the
//! transport listen and link to the other members, and registers
//! INFORMATION_SCHEMA.REPLICAS (`replication/shown.rs`).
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
//! the archive first (`seed`, RULES.md D1492).

mod net;
mod parts;
mod shown;
#[cfg(test)]
mod tests;
mod wholes;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use turborel::db::backup::SeedOptions;
use turborel::db::{Database, LogStorage, OpenedLog, Standby, StorePlace};
use turborel::diagnostics::{Event, ReplicaChange};
use turborel::disk::io::OsFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{FileLogOptions, Log, Lsn};
use turborel_replication::driver::Retention;
use turborel_replication::driver::{Blocking, Inbox, Ticks, Watch};
use turborel_replication::plugin::{Plugged, plugged};
use turborel_replication::{
    Configuration, Driver, DriverJob, GroupLogs, Joined, Make, Member, PageDifferences, ReplicaEvent, ReplicaId, StateTransfer, Vr,
    VrOptions, nonce, seed_member,
};

use self::net::Security;
pub use self::net::{TcpTransport, members_of};
pub use self::shown::{Links, Replicas};
use crate::settings::seeding::{SEED_ARCHIVE, SEED_BACKUP};
use crate::settings::{self, LISTEN, MEMBERS, REPLICA, REPLICATION_CA, REPLICATION_TLS, RETAIN_BYTES, TICK_MS, TLS_CERTIFICATE, TLS_KEY};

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
}

/// \[EXTENSION\] A node started, its driver running as its database's
/// jobs and its transport serving.
pub struct Replication {
    driver: Arc<Driver>,
    transport: Arc<TcpTransport>,
    /// \[DESIGN\] Its asks for runs of whole graphs (RULES.md D1584).
    asks: tokio::task::JoinHandle<()>,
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
    fn committed(&self, _window: (Lsn, Lsn), _log: &[Vec<u8>]) {}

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

/// \[EXTENSION\] Whether `db`'s settings make it a replica, as
/// REPLICATION.REPLICA is not 0.
pub fn replicated(db: &Database) -> bool {
    settings::count(db, REPLICA) > 0
}

/// \[EXTENSION\] Whether a replica reads the setting `name` before its
/// database is opened, though it is not read as the database opens. These
/// are the files it presents to the other members, SERVER.TLS_CERTIFICATE
/// and SERVER.TLS_KEY.
pub fn read_before_open(name: &str) -> bool {
    name.eq_ignore_ascii_case(TLS_CERTIFICATE) || name.eq_ignore_ascii_case(TLS_KEY)
}

/// The TLS of the links, as the settings say. It is none if
/// REPLICATION.TLS is OFF.
fn security(db: &Database) -> Result<Option<Security>> {
    if settings::text(db, REPLICATION_TLS) == turborel::settings::OFF {
        return Ok(None);
    }
    let (chain, key, ca) = (settings::text(db, TLS_CERTIFICATE), settings::text(db, TLS_KEY), settings::text(db, REPLICATION_CA));
    if chain.is_empty() || key.is_empty() || ca.is_empty() {
        return Err(refused("REPLICATION.TLS is ON, so SERVER.TLS_CERTIFICATE, SERVER.TLS_KEY and REPLICATION.CA name its files"));
    }
    let failed = |e: std::io::Error| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D57: cannot take TLS: {e}"));
    let (served_chain, served_key) = crate::tls::identity(&chain, &key).map_err(failed)?;
    let (own_chain, own_key) = crate::tls::identity(&chain, &key).map_err(failed)?;
    let wrong = |e: rustls::Error| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D57: cannot take TLS: {e}"));
    let acceptor =
        TlsAcceptor::from(crate::tls::mutual_config(served_chain, served_key, crate::tls::roots(&ca).map_err(failed)?).map_err(wrong)?);
    let connector =
        TlsConnector::from(crate::tls::presenting_config(crate::tls::roots(&ca).map_err(failed)?, own_chain, own_key).map_err(wrong)?);
    Ok(Some(Security { acceptor, connector }))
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
/// member is malformed, or TLS's files are not named. SQLCODE -915 if TLS's
/// files cannot be taken. Otherwise as `Database::set_log_storage` fails.
pub fn prepare(db: &Database, dir: &Path, new_group: bool) -> Result<Option<Prepared>> {
    if !replicated(db) {
        return Ok(None);
    }
    let me = ReplicaId(u32::try_from(settings::count(db, REPLICA)).unwrap_or(u32::MAX));
    let members = members_of(&settings::text(db, MEMBERS))?;
    let own =
        members.get(&me).cloned().ok_or_else(|| refused(&format!("REPLICATION.REPLICA {} is no member of REPLICATION.MEMBERS", me.0)))?;
    let listen = Some(settings::text(db, LISTEN)).filter(|l| !l.is_empty()).unwrap_or(own);
    let tick = Duration::from_millis(u64::try_from(settings::count(db, TICK_MS)).unwrap_or(u64::MAX));
    let inbox = Arc::new(Inbox::default());
    let links = Arc::new(Links::new(me, &members));
    let transport =
        Arc::new(TcpTransport::new((me, members.clone()), (listen, tick), security(db)?, (Arc::clone(&inbox), Arc::clone(&links)))?);
    transport.remember();
    // A new group's replica is made normal in view 0 (`Vr::new`) as its
    // database is created. Any other is made from its journal, and recovers
    // from the group if that holds nothing.
    let make: Make = Arc::new(|of, replica, recovered| {
        let consensus: Box<dyn turborel_replication::Consensus> = match recovered {
            None => Box::new(Vr::new(of, replica, VrOptions::default())?),
            Some(held) => Box::new(Vr::restart(of, replica, VrOptions::default(), held, nonce())?),
        };
        Ok(consensus)
    });
    let configuration: Vec<Member> = members.iter().map(|(&id, address)| Member { id, address: address.clone() }).collect();
    let plugs = plugged(db, dir, (&configuration, me))?;
    seed(db, dir, (new_group, plugs.journal.is_some()))?;
    let (sending, transfer) = parts_of(&plugs, &transport, dir);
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
    db.set_log_storage(Box::new(Shared(Arc::clone(&logs))))?;
    Ok(Some(Prepared { logs, transport, links, tick, plugged: (plugs, inbox) }))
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

/// \[EXTENSION\] The transport and state transfer of a node. They are its
/// host plug-ins' where those serve them (RULES.md D270), and otherwise TCP
/// and the differences of pages.
fn parts_of(plugs: &Plugged, tcp: &Arc<TcpTransport>, dir: &Path) -> (Arc<dyn turborel_replication::Transport>, Arc<dyn StateTransfer>) {
    let sending: Arc<dyn turborel_replication::Transport> = match &plugs.transport {
        Some(plugin) => Arc::<turborel_replication::plugin::PluginTransport>::clone(plugin),
        None => Arc::<TcpTransport>::clone(tcp),
    };
    let transfer: Arc<dyn StateTransfer> = match &plugs.transfer {
        Some(plugin) => Arc::<turborel_replication::plugin::PluginTransfer>::clone(plugin),
        None => Arc::new(PageDifferences::new(Arc::new(OsFileSystem), dir)),
    };
    (sending, transfer)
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
        let asks = wholes::ask(runtime, db.clone(), (Arc::clone(&self.transport), Arc::clone(&self.links)), (self.tick, timing.lost()));
        Ok(Replication { driver, transport: self.transport, asks })
    }
}

impl Replication {
    /// \[EXTENSION\] Its driver.
    pub fn driver(&self) -> &Arc<Driver> {
        &self.driver
    }

    /// \[EXTENSION\] Its transport.
    pub fn transport(&self) -> &Arc<TcpTransport> {
        &self.transport
    }

    /// \[EXTENSION\] Stops the node before `db`, its database, closes. Its
    /// transport is ended, its driver halted, and the database deposed, so
    /// it serves no more and closes as a replica's does, logging nothing
    /// (`Database::close`). The database's work in flight on the driver's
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
        self.transport.stop();
        self.asks.abort();
        self.driver.settle(refused("the node stopped"));
        // Its queries' parts spread no more.
        db.set_spreader(None)?;
        db.depose()
    }
}

/// `configuration` as REPLICATION.MEMBERS names it, `number=host:port`
/// separated by commas.
fn members_text(configuration: &[Member]) -> String {
    configuration.iter().map(|m| format!("{}={}", m.id.0, m.address)).collect::<Vec<_>>().join(",")
}
