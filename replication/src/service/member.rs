//! \[EXTENSION\] A group of the log service as one member holds it
//! (RULES.md D3100, D3101). It is the crate's driver over Viewstamped
//! Replication and a journal on files, joined to a relay in place of a
//! database, and it answers its clients' requests.
//!
//! A member opened over a journal holding nothing is made new only if the
//! group is new, as its creator says, and otherwise recovers from the
//! group, as a replica of a database does (RULES.md D57). So a member whose
//! files were lost takes the group's state, whatever it is told. A group
//! made new at a base begins its log after it (RULES.md D3601). The member
//! writes that to its journal as a retention through the base, delivered,
//! before anything else, and its relay as given the log through it, so
//! opened again it begins there too.
//!
//! \[DESIGN\] A member whose driver halted of I/O or of a limit on
//! resources, as a full disk or STORAGE.MAX_BYTES fails its journal or
//! its relay's file, is started again in place from its files by its job,
//! as a replica of a database is (`LogMember::remaking`, RULES.md D1429,
//! D3642). Its relay holds what it was last given, so it opens again as
//! it is, and its consensus recovers from the group.
//!
//! A request is answered at once, or, if `wait` says, a sync waits until
//! its position is committed. A simulator asks with no wait and asks again.
//! A member serving as no primary refuses what only a primary does, naming
//! the member it last saw serve, so its client asks there next.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use turborel::disk::io::FileSystem;
use turborel::error::{Result, SqlError, SqlState};
use turborel::log::{FileLog, FileLogOptions, Log};

use super::relay::{Relay, Taken, Wrapped, not_serving, unwrap};
use super::wire::{Answer, Refusal, Request, Status};
use crate::driver::{Joined, Remake, Watch};
use crate::{
    Configuration, Consensus, Driver, Journal, LogJournal, Lsn, Parts, Record, Recovered, ReplicaEvent, ReplicaId, Vr, VrOptions, misuse,
};

/// The directory of a member's journal within its own.
const JOURNAL: &str = "log";

/// \[EXTENSION\] Where and how a member of a group is kept.
pub struct MemberFiles {
    /// The file system.
    pub fs: Arc<dyn FileSystem>,
    /// Its directory.
    pub dir: PathBuf,
    /// The group's members, and this one among them.
    pub members: (Configuration, ReplicaId),
    /// Whether the group is new, so a member with nothing is made new.
    pub new: bool,
    /// \[EXTENSION\] The position a new group's log begins after, 0 for
    /// one that begins at the first, so a member made new holds the log as
    /// though every record through it were let go (RULES.md D3601).
    pub base: Lsn,
    /// The bytes of records before the floor its journal keeps at least.
    pub retain_bytes: u64,
}

/// \[EXTENSION\] A group as a member holds it.
pub struct LogMember {
    group: u64,
    driver: Arc<Driver>,
    relay: Arc<Relay>,
    /// The member last seen serving as primary, 0 if none.
    primary: Arc<AtomicU32>,
    /// The longest a sync is held before it is answered with the log as
    /// it is, so the writer asks again (`waiting`).
    sync_wait: Duration,
}

/// \[DESIGN\] The longest a member holds a sync unless told otherwise,
/// for a member made without a node's tick, as a test's or a simulator's
/// (RULES.md D3923). A log node tells its own, half its writers' wait
/// (CLUSTER.LOG_WAIT_MS). Ten seconds is that wait's default, ten view
/// timeouts at the default tick, the most a writer waits by default, so no
/// sync is held past what any writer would wait, and the writers of a test
/// or a simulator, each waiting as it chooses, are answered within it.
const SYNC_WAIT: Duration = Duration::from_secs(10);

/// A watch telling the server's, and noting the primary of each view.
struct Seen {
    told: Arc<dyn Watch>,
    primary: Arc<AtomicU32>,
}

impl Watch for Seen {
    fn committed(&self, window: (Lsn, Lsn), log: &[Record]) {
        self.told.committed(window, log);
    }
    fn serving(&self, view: u64) {
        self.told.serving(view);
    }
    fn stopped(&self) {
        self.told.stopped();
    }
    fn outcome(&self, at: Lsn, record: &[u8], kept: Option<bool>) {
        self.told.outcome(at, record, kept);
    }
    fn event(&self, event: &ReplicaEvent) {
        if let ReplicaEvent::ViewChanged { primary, .. } = event {
            self.primary.store(primary.0, Ordering::Relaxed);
        }
        self.told.event(event);
    }
    fn installed(&self, at: Lsn) {
        self.told.installed(at);
    }
    fn fetching(&self, from: ReplicaId) {
        self.told.fetching(from);
    }
    fn answering(&self, from: ReplicaId) {
        self.told.answering(from);
    }
    fn epoch(&self, epoch: u64, configuration: &Configuration) {
        self.told.epoch(epoch, configuration);
    }
}

/// The journal of `files`, opened or made, and what it held.
fn journal(files: &MemberFiles) -> Result<(LogJournal, Recovered)> {
    let dir = files.dir.join(JOURNAL);
    let hashes = turborel::hash::builtin();
    let log = if FileLog::exists(&*files.fs, &dir)? {
        FileLog::open(Arc::clone(&files.fs), &dir, &hashes, &[], FileLogOptions::default())?.0
    } else {
        let hash = hashes.first().cloned().ok_or_else(|| misuse("no hash function is built"))?;
        files.fs.create_dir_all(&files.dir)?;
        FileLog::create(Arc::clone(&files.fs), &dir, hash, FileLogOptions::default())?
    };
    let log: Arc<dyn Log> = Arc::new(log);
    LogJournal::open(log)
}

/// Writes to `journal` and `relay`, both new, that a group's log begins
/// after `base` (RULES.md D3601): the journal lets go every record through
/// it, given its relay, and the relay holds the log through it.
fn begun_at(journal: &mut LogJournal, relay: &Relay, base: Lsn) -> Result<()> {
    journal.retain(base)?;
    journal.delivered(base)?;
    journal.flush()?;
    relay.begin_at(base)
}

/// Whether a journal recovered holds anything.
fn holds_any(recovered: &Recovered) -> bool {
    recovered.state.is_some() || !recovered.records.is_empty() || recovered.first > Lsn(0)
}

impl LogMember {
    /// \[EXTENSION\] The member of `group` kept as `files` say, its driver
    /// joined to `joined` and to its relay, which holds the log through
    /// where it was last given it.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if its files cannot be read or made, -916 if they are
    /// damaged, -910 if the members do not name it.
    pub fn open(group: u64, files: &MemberFiles, joined: Joined) -> Result<LogMember> {
        let (mut journal, mut recovered) = journal(files)?;
        let (configuration, me) = (&files.members.0, files.members.1);
        let made = files.new && !holds_any(&recovered);
        let relay = Arc::new(Relay::open(Arc::clone(&files.fs), &files.dir)?);
        let consensus: Box<dyn Consensus> = if made {
            if files.base > Lsn(0) {
                begun_at(&mut journal, &relay, files.base)?;
                (recovered.first, recovered.delivered) = (files.base, files.base);
            }
            Box::new(Vr::new_at(configuration, me, VrOptions::default(), files.base.0)?)
        } else {
            Box::new(Vr::restart(configuration, me, VrOptions::default(), recovered.clone(), crate::nonce())?)
        };
        let primary = Arc::new(AtomicU32::new(0));
        let watch: Arc<dyn Watch> = Arc::new(Seen { told: joined.watch, primary: Arc::clone(&primary) });
        let parts = Parts {
            consensus,
            journal: Box::new(journal),
            first: recovered.first,
            records: recovered.records,
            delivered: recovered.delivered,
            retain_bytes: files.retain_bytes,
            transport: joined.transport,
            inbox: joined.inbox,
            ticker: joined.ticker,
            wait: joined.wait,
            watch,
            transfer: joined.transfer,
        };
        let driver = Driver::new(parts);
        driver.join(relay.state().through)?;
        Ok(LogMember { group, driver, relay, primary, sync_wait: SYNC_WAIT })
    }

    /// \[DESIGN\] What makes the consensus and journal of the member kept
    /// as `files` say again from its files, as its node would open it, for
    /// its job to start its driver again once it halts of I/O or of a
    /// limit on resources (RULES.md D1429, D3642). The journal is opened
    /// as a crash would leave it, and the consensus recovers from the
    /// group, whether or not the group was new.
    pub fn remaking(files: &MemberFiles) -> Remake {
        let files = MemberFiles {
            fs: Arc::clone(&files.fs),
            dir: files.dir.clone(),
            members: files.members.clone(),
            new: false,
            base: files.base,
            retain_bytes: files.retain_bytes,
        };
        Arc::new(move || {
            let (journal, recovered) = journal(&files)?;
            let (configuration, me) = (&files.members.0, files.members.1);
            let consensus: Box<dyn Consensus> =
                Box::new(Vr::restart(configuration, me, VrOptions::default(), recovered.clone(), crate::nonce())?);
            let journal: Box<dyn Journal> = Box::new(journal);
            Ok((consensus, journal, recovered))
        })
    }

    /// \[EXTENSION\] It, holding a sync `most` at the longest before it
    /// answers with the log as it is.
    #[must_use]
    pub fn waiting(self, most: Duration) -> LogMember {
        LogMember { sync_wait: most, ..self }
    }

    /// \[EXTENSION\] The member of `group` over a driver and relay made
    /// elsewhere, as a simulator makes them. It names no primary it saw,
    /// as it watches none.
    pub fn over(group: u64, driver: Arc<Driver>, relay: Arc<Relay>) -> LogMember {
        LogMember { group, driver, relay, primary: Arc::new(AtomicU32::new(0)), sync_wait: SYNC_WAIT }
    }

    /// \[EXTENSION\] Its group.
    pub fn group(&self) -> u64 {
        self.group
    }

    /// \[EXTENSION\] Its driver, which a job of its node turns, the relay
    /// its standby.
    pub fn driver(&self) -> &Arc<Driver> {
        &self.driver
    }

    /// \[EXTENSION\] Its relay, the driver's standby.
    pub fn relay(&self) -> &Arc<Relay> {
        &self.relay
    }

    /// \[EXTENSION\] The member it last saw serve as primary, if any.
    pub fn primary(&self) -> Option<u32> {
        Some(self.primary.load(Ordering::Relaxed)).filter(|&p| p > 0)
    }

    /// \[EXTENSION\] Through where it knows the log committed. A primary
    /// knows it by its consensus, and a backup by what it was given.
    /// \[DESIGN\] A backup tells no less than its journal holds durably as
    /// given, which a crash keeps, though its relay's file, written as a
    /// claim or a floor changes, names an earlier position (RULES.md D4143).
    pub fn committed(&self) -> Lsn {
        if self.driver.serving().is_some() {
            self.driver.committed()
        } else {
            self.relay.state().through.max(self.driver.positions().1)
        }
    }

    /// \[EXTENSION\] What it holds of the group.
    pub fn status(&self) -> Status {
        self.caught_up();
        let state = self.relay.state();
        let (epoch, leader) = self.relay.current();
        let serving = self.driver.serving().is_some();
        let nonce = self.relay.current_nonce();
        Status { known: true, serving, committed: self.committed(), epoch, leader, nonce, floor: state.floor }
    }

    /// \[EXTENSION\] The answer to `request`, a sync waiting for its
    /// position if `wait` says, as the module's documentation tells.
    pub fn handle(&self, request: &Request, wait: bool) -> Answer {
        self.answer(request, wait).unwrap_or_else(|e| Answer::Refused(self.refusal(&e)))
    }

    /// Its relay given what its log committed, as a primary's is given
    /// nothing by its driver. One that fails is tried again at the next
    /// status or read, as the relay keeps what it had.
    fn caught_up(&self) {
        if self.driver.serving().is_some() {
            let _again = self.relay.catch_up(self.driver.committed());
        }
    }

    /// The refusal `e` is: a member serving as no primary names the one it
    /// last saw serve.
    fn refusal(&self, e: &SqlError) -> Refusal {
        if e.state == Some(SqlState::CONNECTION_FAILURE) {
            return Refusal::NotPrimary(self.primary());
        }
        Refusal::Failed(e.to_string())
    }

    /// The answer to `request`.
    fn answer(&self, request: &Request, wait: bool) -> Result<Answer> {
        match request {
            Request::Status { .. } => Ok(Answer::Status(self.status())),
            Request::Create { .. } | Request::CreateAt { .. } | Request::Drop { .. } => Ok(Answer::Done),
            Request::Claim { nonce, address, .. } => {
                let view = self.driver.serving().ok_or_else(not_serving)?;
                let at = self.relay.claim(*nonce, address)?;
                Ok(Answer::Claimed { view, at })
            }
            Request::Append { epoch, nonce, records, .. } => {
                let view = self.driver.serving().ok_or_else(not_serving)?;
                Ok(match self.relay.append((*epoch, *nonce, self.committed()), records)? {
                    Taken::At(positions) => Answer::Appended { view, positions },
                    Taken::Fenced(epoch) => Answer::Refused(Refusal::Fenced(epoch)),
                    Taken::Unsettled(epoch) => Answer::Refused(Refusal::Unsettled(epoch)),
                })
            }
            Request::Sync { through, view, .. } => self.sync((*through, *view), wait),
            Request::Read { from, most, .. } => self.read(*from, *most),
            Request::Floor { through, .. } => self.relay.set_floor(*through).map(|_| Answer::Done),
            Request::Pin { .. }
            | Request::Unpin { .. }
            | Request::Get { .. }
            | Request::List { .. }
            | Request::Size { .. }
            | Request::Copy { .. }
            | Request::Restore { .. } => Err(misuse("a log node keeps no store, so ask a page node")),
            // The log node takes it as a claim once the order is checked.
            Request::Ordered { .. } => Err(misuse("an ordered claim is taken by the log node, not the group's member")),
            // Followers are the node's to note, beside its members
            // (RULES.md D3740).
            Request::Follow { .. } | Request::Followers { .. } => Err(misuse("a group's member notes no follower")),
        }
    }

    /// Answers once `through`, appended in `view`, is committed, at once
    /// if `wait` says not to wait. Only the primary of that view answers:
    /// of another, the record at `through` may be another's, so its writer
    /// settles it from the log (RULES.md D3102).
    fn sync(&self, (through, view): (Lsn, u64), wait: bool) -> Result<Answer> {
        let serving = self.driver.serving().ok_or_else(not_serving)?;
        if serving != view {
            return Err(in_doubt(through, view));
        }
        if self.relay.log().is_none() {
            return Err(not_serving());
        }
        if wait && self.committed() < through {
            self.driver.synced_within(through, self.sync_wait)?;
        }
        Ok(Answer::Synced(self.committed()))
    }

    /// The clients' records committed from `from`, of about `most` bytes,
    /// the service's own left out. Records let go are refused, as the
    /// client must begin from a checkpoint past them.
    fn read(&self, from: Lsn, most: u32) -> Result<Answer> {
        self.caught_up();
        let committed = self.committed();
        let from = from.max(Lsn(1));
        let (most, mut bytes, mut records) = (usize::try_from(most).unwrap_or(usize::MAX), 0_usize, Vec::new());
        let log = self.driver.log();
        for (index, read) in log.read_from(from).enumerate() {
            let (at, record) = read?;
            if index == 0 && at > from {
                return Err(misuse(&format!("the group's records before position {} were let go", at.0)));
            }
            if at > committed || bytes >= most {
                break;
            }
            if let Wrapped::Data(body) = unwrap(&record)? {
                bytes = bytes.saturating_add(body.len());
                records.push((at, body.to_vec()));
            }
        }
        Ok(Answer::Records { committed, records })
    }
}

/// \[EXTENSION\] The words that end a member's refusal of a sync of a
/// record appended in a view that ended, by which its writer knows to
/// settle the record from the log (RULES.md D3102).
pub const VIEW_ENDED: &str = "which ended, so it is in doubt";

/// The error of a sync of a record a primary of an earlier view appended.
fn in_doubt(through: Lsn, view: u64) -> SqlError {
    SqlError::new(
        turborel::error::Code::Connection,
        format!("[EXTENSION] RULES.md D3102: the record at {} was appended in view {view}, {VIEW_ENDED}", through.0),
    )
}

/// \[EXTENSION\] The directory of group `group`'s member within a node's
/// directory `dir`.
pub fn group_dir(dir: &Path, group: u64) -> PathBuf {
    dir.join(format!("g{group}"))
}
