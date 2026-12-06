//! \[EXTENSION\] A log node (RULES.md D3100, D3101, D3103). It is a member
//! of every range's group, each a group of Viewstamped Replication over
//! the node's links, its member holding the log and no database
//! (`turborel_replication::service`). Each group's member keeps its
//! journal and its relay's state in `cluster/g<range>` of the node's
//! directory, and is turned by jobs of the node's own database, as a
//! replica's driver is (`DriverJob::restarting_over`). One that halts of
//! I/O or of a limit on resources is started again in place from its
//! files, as a replica's is (RULES.md D1429, D3642).
//!
//! One hub takes every link (`replication/net/hub.rs`). A member's link
//! names its group, and the node hands it to that group's member. A group
//! the node holds no member of is learned so, and its member recovers from
//! the group, as a replica whose journal holds nothing does (RULES.md
//! D57). A client's request is answered by its group's member. A group is
//! made new only by a client's creation, which a client sends only when
//! every log node answers that it holds none (`cluster/client.rs`). As
//! the node starts, each group in its directory is opened again. A group
//! made new at a base begins its log after it (RULES.md D3601). A group
//! dropped has its member stopped and its directory removed (RULES.md
//! D3603).
//!
//! The primary of a range's group notes its followers and when it last
//! heard the range's writer, in memory (`logs/followed.rs`, RULES.md
//! D3740, D3742).
//!
//! The node shows its log nodes, its ranges and each range's group in
//! INFORMATION_SCHEMA's cluster views (`logs/shown.rs`, RULES.md D3551).
//!
//! A group's files are the node's own, under its directory, so its
//! database counts them as they are written (RULES.md D3425). A member
//! holds whatever its group commits, so the bound is kept where records
//! come in. A client's append is admitted against the node's limit before
//! the group takes it, and refused with SQLSTATE 53100 if it has no room.
//! A state transfer stages through the database's staging file system,
//! admitted and waiting as a replica's does, and the bytes a journal
//! retains are held to the room the limit leaves free.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::db::{Database, Standby};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::driver::{Blocking, Ticks};
use turborel_replication::service::{Answer, LogMember, MemberFiles, Refusal, Request, Status, group_dir};
use turborel_replication::{Configuration, DriverJob, Joined, Lsn, Member, ReplicaId, WholeFiles, staging_dir};

use self::followed::{Followed, lease_ticks};
use self::shown::GroupWatch;
use super::shown as cluster_shown;
use crate::replication::{Hub, Links, Serve, TcpTransport};

mod followed;
mod shown;

/// The directory of a node's groups within its own.
pub const GROUPS_DIR: &str = "cluster";

/// \[EXTENSION\] How a log node is made.
pub struct LogConfig {
    /// The node's number, and the address of each log node by its number.
    pub members: (ReplicaId, BTreeMap<ReplicaId, String>),
    /// The address it takes links at.
    pub listen: String,
    /// Its directory.
    pub dir: PathBuf,
    /// The time between its consensus's ticks.
    pub tick: Duration,
    /// The bytes before the floor each group's journal keeps.
    pub retain_bytes: u64,
    /// How long a member holds a sync before it answers with the log as
    /// it is, half a compute node's wait so it asks again within it.
    pub hold: Duration,
}

/// A group's member as the node holds it.
struct Held {
    member: Arc<LogMember>,
    transport: Arc<TcpTransport>,
    /// What its links show, and the epoch and view its member knows.
    links: Arc<Links>,
    /// The database whose jobs run the member's driver. Each group has
    /// one of its own, as a job's label is one of its database's alone.
    jobs: Database,
}

/// The groups of a node, and what makes another.
struct Groups {
    db: Database,
    runtime: Handle,
    config: LogConfig,
    held: Mutex<BTreeMap<u64, Arc<Held>>>,
    /// What its groups' primaries heard of followers and writers.
    followed: Followed,
}

/// \[EXTENSION\] A log node started.
pub struct LogNode {
    groups: Arc<Groups>,
    hub: Arc<Hub>,
}

/// An error of the node's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3101: {why}"))
}

/// The groups kept in `dir`, by the names of their directories.
fn kept_groups(fs: &dyn FileSystem, dir: &Path) -> Result<Vec<u64>> {
    if !fs.exists(dir)? {
        return Ok(Vec::new());
    }
    let names = fs.read_dir(dir)?;
    let mut groups: Vec<u64> = names.iter().filter_map(|path| path.file_name()?.to_str()?.strip_prefix('g')?.parse::<u64>().ok()).collect();
    groups.sort_unstable();
    Ok(groups)
}

impl LogNode {
    /// \[EXTENSION\] Starts the log node `config` says, its members turned
    /// by jobs of `db`, its node's own database, and its hub listening on
    /// `runtime`. Each group kept in its directory is opened again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the node is none of the log nodes; -915 if its
    /// files cannot be read or it cannot listen; as a group fails to open.
    pub fn start(db: &Database, runtime: &Handle, config: LogConfig) -> Result<LogNode> {
        if !config.members.1.contains_key(&config.members.0) {
            return Err(refused(&format!("CLUSTER.NODE {} is no log node of CLUSTER.LOG_NODES", config.members.0.0)));
        }
        let (listen, tick) = (config.listen.clone(), config.tick);
        let kept = kept_groups(&OsFileSystem, &config.dir.join(GROUPS_DIR))?;
        let lease = tick.saturating_mul(u32::try_from(lease_ticks()).unwrap_or(u32::MAX));
        let followed = Followed::new(lease);
        let groups = Arc::new(Groups { db: db.clone(), runtime: runtime.clone(), config, held: Mutex::default(), followed });
        for group in kept {
            groups.open(group, None)?;
        }
        let serve: Arc<dyn Serve> = Arc::<Groups>::clone(&groups);
        let hub = Arc::new(Hub::new(db, (listen, tick), serve)?);
        hub.serve(runtime, db)?;
        cluster_shown::register(db, &groups, true)?;
        Ok(LogNode { groups, hub })
    }

    /// \[EXTENSION\] The groups it holds a member of.
    pub fn groups(&self) -> Vec<u64> {
        self.groups.held.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect()
    }

    /// \[EXTENSION\] What it holds of `group`, if it holds a member.
    pub fn status(&self, group: u64) -> Option<Status> {
        self.groups.held(group).map(|held| held.member.status())
    }

    /// \[EXTENSION\] Stops the node: its hub, its links and its members'
    /// drivers.
    pub fn stop(&self) {
        self.hub.stop();
        let taken = std::mem::take(&mut *self.groups.held.lock().unwrap_or_else(PoisonError::into_inner));
        for held in taken.values() {
            held.stop("the log node stopped");
        }
    }
}

impl Held {
    /// Stops the member: its links, its driver, its relay and its jobs,
    /// telling a sync that waits `why`.
    fn stop(&self, why: &str) {
        self.transport.stop();
        self.member.driver().settle(refused(why));
        // A relay retired lets its log go, so nothing holds it after.
        let _gone = self.member.relay().retire();
        // Its jobs end with it, and a close that fails leaves nothing.
        let _closed = self.jobs.close();
    }
}

impl Groups {
    /// The member of `group` held, if any.
    fn held(&self, group: u64) -> Option<Arc<Held>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner).get(&group).cloned()
    }

    /// The member of `group`, opened if not held, and started. With `made`
    /// it is new if it holds nothing, its log beginning after the base
    /// `made` names (RULES.md D3601).
    fn open(&self, group: u64, made: Option<Lsn>) -> Result<Arc<Held>> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = held.get(&group) {
            return Ok(Arc::clone(open));
        }
        let config = &self.config;
        let (transport, inbox, links) = TcpTransport::hosted(&self.db, config.members.clone(), (config.tick, group))?;
        let dir = group_dir(&config.dir.join(GROUPS_DIR), group);
        let os: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
        let fs = self.db.counted_file_system(Arc::clone(&os))?;
        // What a fetch staged before the process ended is let go, as no
        // fetch of a group not held is under way (RULES.md D3424).
        let staged = staging_dir(&dir);
        if fs.exists(&staged)? {
            fs.remove_tree(&staged)?;
        }
        let joined = Joined {
            transport: Arc::<TcpTransport>::clone(&transport),
            inbox,
            ticker: Arc::new(Ticks::every(config.tick)),
            wait: Arc::new(Blocking { most: config.tick }),
            watch: Arc::new(GroupWatch(Arc::clone(&links))),
            transfer: Arc::new(WholeFiles::new(self.db.staging_file_system(os)?, staging_dir(&dir))),
        };
        let configuration: Configuration = config.members.1.iter().map(|(&id, address)| Member { id, address: address.clone() }).collect();
        let retain_bytes = Standby::space(&self.db).map_or(config.retain_bytes, |space| space.retained(config.retain_bytes));
        let (new, base) = (made.is_some(), made.unwrap_or_default());
        let files = MemberFiles { fs, dir, members: (configuration, config.members.0), new, base, retain_bytes };
        // A sync is held half a writer's wait at most, so it is answered
        // before the writer gives up and asks again.
        let member = Arc::new(LogMember::open(group, &files, joined)?.waiting(config.hold));
        let relay: Arc<dyn Standby> = Arc::<turborel_replication::service::Relay>::clone(member.relay());
        let jobs = Database::new();
        let remake = LogMember::remaking(&files);
        let job = DriverJob::restarting_over(&jobs, member.driver(), (config.tick, relay), remake)?;
        transport.serve_hosted(&self.runtime, &self.db, jobs.job_asker(job));
        jobs.request_job(job, Duration::ZERO);
        let opened = Arc::new(Held { member, transport, links, jobs });
        held.insert(group, Arc::clone(&opened));
        Ok(opened)
    }
}

impl Groups {
    /// Drops `group` (RULES.md D3603): its member is stopped and taken out,
    /// so no link or request reaches it, and then its directory is removed.
    /// A group not held, or held no more, is dropped already, so a drop
    /// asked again does nothing more.
    fn dropped(&self, group: u64) -> Result<()> {
        let taken = self.held.lock().unwrap_or_else(PoisonError::into_inner).remove(&group);
        self.followed.forget(group);
        if let Some(held) = taken {
            held.stop("the range was dropped");
        }
        let dir = group_dir(&self.config.dir.join(GROUPS_DIR), group);
        let fs = self.db.counted_file_system(Arc::new(OsFileSystem))?;
        if fs.exists(&dir)? {
            fs.remove_tree(&dir)?;
        }
        Ok(())
    }

    /// The refusal of `request` if it is an append whose records the
    /// node's STORAGE.MAX_BYTES leaves no room for, as the module says.
    fn admitted(&self, request: &Request) -> Option<Answer> {
        let Request::Append { group, records, .. } = request else { return None };
        let bytes = records.iter().fold(0_u64, |sum, r| sum.saturating_add(u64::try_from(r.len()).unwrap_or(u64::MAX)));
        let dir = group_dir(&self.config.dir.join(GROUPS_DIR), *group);
        self.db.admit_outside(&dir, bytes).err().map(|e| Answer::Refused(Refusal::Full(e.to_string())))
    }
}

/// The answer of a node to `request` of a group it does not hold and does
/// not make: a status of none, else a refusal of no such group.
fn unheld(request: &Request) -> Answer {
    match request {
        Request::Status { .. } => Answer::Status(Status {
            known: false,
            serving: false,
            committed: Lsn(0),
            epoch: 0,
            leader: String::new(),
            link: String::new(),
            nonce: 0,
            floor: Lsn(0),
        }),
        Request::Create { .. }
        | Request::CreateAt { .. }
        | Request::Drop { .. }
        | Request::Follow { .. }
        | Request::Followers { .. }
        | Request::Claim { .. }
        | Request::Append { .. }
        | Request::Sync { .. }
        | Request::Read { .. }
        | Request::Floor { .. }
        | Request::Pin { .. }
        | Request::Unpin { .. }
        | Request::Get { .. }
        | Request::List { .. }
        | Request::Size { .. }
        | Request::Copy { .. }
        | Request::Restore { .. }
        | Request::Ordered { .. } => Answer::Refused(Refusal::NoGroup),
    }
}

impl Serve for Groups {
    fn answer(&self, request: &Request) -> Answer {
        let group = request.group();
        if let Request::Drop { .. } = request {
            return self.dropped(group).map_or_else(|e| Answer::Refused(Refusal::Failed(e.to_string())), |()| Answer::Done);
        }
        if let Request::Ordered { order, .. } = request {
            // [EXTENSION] RULES.md D3750. A page node's claim by a
            // restore's order, taken as CLAIM once the order is checked.
            return super::roles::ordered::claimed(group, order, |asked| self.answer(asked));
        }
        if let Some(held) = self.held(group) {
            if let Some(heard) = self.followed.answer(request, (&held.member.status(), held.member.primary())) {
                return heard;
            }
            return self.admitted(request).unwrap_or_else(|| held.member.handle(request, true));
        }
        let made = match request {
            Request::Create { .. } => Some(Lsn(0)),
            Request::CreateAt { base, .. } => Some(*base),
            Request::Status { .. }
            | Request::Claim { .. }
            | Request::Append { .. }
            | Request::Sync { .. }
            | Request::Read { .. }
            | Request::Floor { .. }
            | Request::Pin { .. }
            | Request::Unpin { .. }
            | Request::Get { .. }
            | Request::List { .. }
            | Request::Size { .. }
            | Request::Drop { .. }
            | Request::Follow { .. }
            | Request::Followers { .. }
            | Request::Copy { .. }
            | Request::Restore { .. }
            | Request::Ordered { .. } => None,
        };
        if let Some(base) = made {
            return match self.open(group, Some(base)) {
                Ok(_) => Answer::Done,
                Err(e) => Answer::Refused(Refusal::Failed(e.to_string())),
            };
        }
        unheld(request)
    }

    /// The transport of a group held. A link never makes a group: the
    /// node opened every group it kept as it started, and makes a new one
    /// only when asked to create it. A group opened at a peer's link, not
    /// yet created here, would be a member holding nothing, recovering and
    /// never answering, so the peer's link is refused until the group is
    /// created and the peer links again (RULES.md D3103).
    fn transport(&self, group: u64) -> Option<Arc<TcpTransport>> {
        self.held(group).map(|held| Arc::clone(&held.transport))
    }
}
