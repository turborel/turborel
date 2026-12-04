//! \[EXTENSION\] The driver's log (RULES.md D25, D57). It is the core
//! `Log` a replica's database writes to and recovers from, over its
//! driver. Its positions are the consensus's. `append` steps the
//! consensus, and `sync(p)` waits (`Wait`) until the consensus commits
//! `p`. A record appended in a service that ended before it was committed
//! is in doubt (RULES.md D25), and its sync fails. An append whose journal
//! write failed once the consensus gave its position is in doubt too
//! (SQLSTATE 08007, RULES.md D3401). Its records are the
//! journal's as written. The database, opened to follow, reads them
//! through its last checkpoint, then follows them through the position
//! the log knows committed (`Log::committed`, `Database::open_following`,
//! RULES.md D1413).
//!
//! `GroupLogs` is the log storage giving the database this log as it is
//! opened from its files. The log is of a driver made before, or, on
//! files, of one made as the database opens, its journal the file log in
//! the directory's `log/`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel::db::{LogStorage, OpenedLog, StorePlace};
use turborel::disk::io::Durability;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{FileLog, FileLogOptions, Log, LogCapabilities, Records};

use super::{Core, Driver, Inbox, Parts, Remake, Ticker, Wait, Watch, misuse, position};
use crate::storage::{journal_dir, told};
use crate::{Configuration, Consensus, HandOver, Input, Journal, LogJournal, Lsn, Member, Recovered, ReplicaId, StateTransfer, Transport};

/// \[EXTENSION\] A replica's log, over its driver, as the module's
/// documentation describes.
pub struct GroupLog {
    driver: Arc<Driver>,
    /// The service it was given to a promoted database for, if one
    /// (RULES.md D3112).
    service: Option<u64>,
}

impl GroupLog {
    /// The log of `driver`.
    pub fn of(driver: Arc<Driver>) -> GroupLog {
        GroupLog { driver, service: None }
    }

    /// The log of `driver` a database promoted in service `service`
    /// writes through. Its syncs are answered by what that service
    /// committed alone, as the service that follows it may hold another's
    /// record where its own was (RULES.md D3112).
    pub fn serving(driver: Arc<Driver>, service: u64) -> GroupLog {
        GroupLog { driver, service: Some(service) }
    }
}

impl Driver {
    /// Appends `record`, at the position the consensus gives it. One the
    /// replica takes no record for is refused as a connection lost, so its
    /// client connects again, to the primary of the view then (RULES.md
    /// D1490). The replica's service is ending, or it hands its view on,
    /// or the log is of a service that ended (`service`, RULES.md D3112).
    /// One whose journal write failed may yet commit, so its append is in
    /// doubt (SQLSTATE 08007), never failed (`appending`, RULES.md D3401).
    fn append(&self, record: &[u8], service: Option<u64>) -> Result<Lsn> {
        let mut core = self.core()?;
        core.assigned = None;
        if core.serving.is_none() || service.is_some_and(|s| s != core.services.last()) {
            return Err(not_taken());
        }
        let at = core.appending(Input::Append(record.to_vec()))?.ok_or_else(not_taken)?;
        core.own.insert(at.0, record.to_vec());
        Ok(at)
    }

    /// \[EXTENSION\] Appends `record` as a reconfiguration to
    /// `configuration` [VRR §7], at the position the consensus gives it,
    /// the last of the epoch.
    fn reconfigure(&self, record: &[u8], configuration: Configuration) -> Result<Lsn> {
        let mut core = self.core()?;
        core.assigned = None;
        if core.serving.is_none() {
            return Err(misuse("the log's replica serves as no primary"));
        }
        let at = core.appending(Input::Reconfigure { record: record.to_vec(), configuration })?.ok_or_else(|| {
            misuse(concat!(
                "the log's replica serves as no primary, or reconfigures already, or a member added is numbered no higher ",
                "than every number the group gave (RULES.md D1421), or too few members are kept for the new to join: ",
                "f + 1 of the members named must be members now (RULES.md D2935)"
            ))
        })?;
        core.own.insert(at.0, record.to_vec());
        Ok(at)
    }

    /// \[EXTENSION\] Asks the consensus to hand its primacy to member `to`
    /// (RULES.md D1490), and waits for its answer, as a sync waits. It is
    /// begun once this replica stopped serving, its view given up for the
    /// member's.
    fn hand_over(self: &Arc<Self>, to: ReplicaId) -> Result<()> {
        {
            let mut core = self.core()?;
            if core.serving.is_none() {
                return Err(misuse("the log's replica serves as no primary"));
            }
            core.handed = super::Handed::Waiting;
            core.step(Input::HandOver(to))?;
        }
        self.changed.notify_all();
        loop {
            let mut core = self.core()?;
            if let Some(answer) = core.handed.take() {
                return answered(answer, to);
            }
            if core.serving.is_none() {
                return Err(not_taken());
            }
            drop(core);
            self.wait.wait(self)?;
        }
    }

    /// \[EXTENSION\] Waits up to `most` for `through` to be committed, as a
    /// log's sync waits with no bound, and gives whether it is. A log
    /// service's member answers a writer's sync so, its node stopping or
    /// its group no longer able to commit holding no thread for longer
    /// (RULES.md D3102).
    ///
    /// # Errors
    ///
    /// As a sync's.
    pub fn synced_within(self: &Arc<Self>, through: Lsn, most: Duration) -> Result<bool> {
        let began = Instant::now();
        loop {
            if let Some(synced) = self.synced(through, None) {
                return synced.map(|()| true);
            }
            if began.elapsed() >= most {
                return Ok(false);
            }
            self.wait.wait(self)?;
        }
    }

    /// Whether `through` is committed, or its sync fails, and `None` while
    /// it waits. A sync of a service ended fails as a connection lost even
    /// once the log no longer reaches its position, as the view that
    /// followed took the records after the last it kept (RULES.md D2792).
    /// Only while it serves is a position past the log's end a misuse. A
    /// sync through the log of `service` is answered by what that service
    /// committed once it ended, never by a later one's (RULES.md D3112).
    fn synced(&self, through: Lsn, service: Option<u64>) -> Option<Result<()>> {
        let core = match self.core() {
            Ok(core) => core,
            Err(e) => return Some(Err(e)),
        };
        if let Some(kept) = service.and_then(|s| core.services.ended_with(s, through)) {
            return Some(if kept { Ok(()) } else { Err(stopped_before(through)) });
        }
        if through <= core.op() && core.committed >= through {
            return Some(Ok(()));
        }
        if core.serving.is_none() || through < core.service_start {
            return Some(Err(stopped_before(through)));
        }
        if through > core.op() {
            return Some(Err(misuse(&format!("the log has no position {} yet", through.0))));
        }
        None
    }
}

impl Log for GroupLog {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: self.driver.durable }
    }

    /// \[DESIGN\] Nothing. The replica's journal syncs as its own options
    /// say, whatever LOG.DURABILITY says (RULES.md D57, D25). A record
    /// durable before a backup acknowledges it is what VR's safety rests
    /// on, so no setting of the database may make the journal's syncs no
    /// syncs.
    fn set_durability(&self, _durability: Durability) {}

    fn append(&self, record: &[u8]) -> Result<Lsn> {
        self.driver.append(record, self.service)
    }

    fn sync(&self, through: Lsn) -> Result<()> {
        loop {
            if let Some(synced) = self.driver.synced(through, self.service) {
                return synced;
            }
            self.driver.wait.wait(&self.driver)?;
        }
    }

    /// The records from `from`, or from the first held if `from` was let
    /// go.
    fn read_from(&self, from: Lsn) -> Records<'_> {
        let core = self.driver.core.lock().unwrap_or_else(PoisonError::into_inner);
        let (first, skip) = (core.first, core.index(from).unwrap_or(0));
        let records: Vec<(Lsn, Vec<u8>)> =
            core.records.iter().enumerate().skip(skip).map(|(i, r)| (position(first, i), r.clone())).collect();
        Box::new(records.into_iter().map(Ok))
    }

    fn read_at(&self, at: Lsn) -> Result<Option<Vec<u8>>> {
        let core = self.driver.core.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(core.index(at).and_then(|i| core.records.get(i)).cloned())
    }

    /// \[EXTENSION\] The database holds every record before `before` in its
    /// files. The records before it may go, but for the bytes of them the
    /// retention keeps (RULES.md D57). The consensus lets go what is
    /// committed of them, and the journal follows.
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.driver.core()?.retain_before(before)
    }

    fn reconfigure(&self, record: &[u8], members: &[(u32, String)]) -> Result<Lsn> {
        let configuration = members.iter().map(|(number, address)| Member { id: ReplicaId(*number), address: address.clone() }).collect();
        self.driver.reconfigure(record, configuration)
    }

    fn hand_over(&self, member: u32) -> Result<()> {
        self.driver.hand_over(ReplicaId(member))
    }

    fn members(&self) -> Option<Vec<(u32, String)>> {
        let core = self.driver.core.lock().unwrap_or_else(PoisonError::into_inner);
        Some(core.members.iter().map(|m| (m.id.0, m.address.clone())).collect()).filter(|members: &Vec<_>| !members.is_empty())
    }

    fn end(&self) -> Lsn {
        self.driver.core.lock().unwrap_or_else(PoisonError::into_inner).end()
    }

    /// \[EXTENSION\] Through where the records its database was given, or
    /// it committed serving, are committed (RULES.md D1413), as no view
    /// change replaces them.
    fn committed(&self) -> Lsn {
        let core = self.driver.core.lock().unwrap_or_else(PoisonError::into_inner);
        core.delivered
    }

    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.driver.core.lock().unwrap_or_else(PoisonError::into_inner).bytes_between(from, to)
    }

    /// \[DESIGN\] As its driver confirms them, waiting a while for a
    /// confirmation running late (`driver/reads.rs`, RULES.md D1417,
    /// D1623).
    fn confirm_reads(&self) -> Result<()> {
        if self.driver.confirms_reads_within() { Ok(()) } else { Err(super::reads::unconfirmed()) }
    }
}

/// \[EXTENSION\] The failure of a sync of `through` whose service ended
/// before it committed, as a connection lost, so the client connects again
/// and finds whether it committed (RULES.md D25, D57, D1618).
fn stopped_before(through: Lsn) -> SqlError {
    let why = format!(
        "[EXTENSION] RULES.md D25, D57, D1618: the replica stopped serving before position {} was committed, so connect again",
        through.0
    );
    SqlError::new(Code::Connection, why).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] The failure of an append whose record took position `at`
/// in the consensus's log before `e`, its journal's write or a step after
/// it, failed. The record may stand in the journal and commit in a later
/// view, so whether it was written is known only from the log once the
/// replica is started again (RULES.md D3401, D3402).
fn append_in_doubt(at: Lsn, e: &SqlError) -> SqlError {
    let why = format!(
        concat!(
            "[EXTENSION] RULES.md D3401: the record at position {} may stand though its write failed, ",
            "so whether it is written is known only from the log: {}"
        ),
        at.0,
        e.described()
    );
    SqlError::new(Code::InDoubt, why).with_state(SqlState::TRANSACTION_RESOLUTION_UNKNOWN)
}

/// \[DESIGN\] The refusal of a record the replica takes none for now,
/// as a connection lost (SQLSTATE 08006), which clients connect again
/// after (RULES.md D1413, D1490).
fn not_taken() -> SqlError {
    let why = "[DESIGN] RULES.md D1490: the replica takes no record now, as it stops serving or hands its view on, so connect again";
    SqlError::new(Code::Connection, why).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] The hand-over to `to` as its consensus answered it
/// (RULES.md D1490). A member refused is SQLSTATE TBR03.
fn answered(answer: HandOver, to: ReplicaId) -> Result<()> {
    let why = match answer {
        HandOver::Begun { .. } => return Ok(()),
        HandOver::NotServing => return Err(misuse("the log's replica serves as no primary, or reconfigures or hands its view on already")),
        HandOver::NoMember => format!("member {} is no member of the group", to.0),
        HandOver::Primary => format!("member {} is the primary already", to.0),
        HandOver::Behind => format!(
            "member {} was not heard holding every record committed, or did not come to hold every record within a view timeout",
            to.0
        ),
    };
    Err(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D1490: {why}")).with_state(SqlState::HAND_OVER_REFUSED))
}

/// \[EXTENSION\] What makes a replica's consensus, of the group's
/// configuration, the replica among its members, and what its journal held
/// (`Recovered`). A journal holding nothing makes a replica to recover
/// from the group (RULES.md D57). It is given none only where the host
/// knows the group is new, as a test harness does.
pub type Make = Arc<dyn Fn(&[Member], ReplicaId, Option<Recovered>) -> Result<Box<dyn Consensus>> + Send + Sync>;

/// \[EXTENSION\] What a driver on files is joined to beside its consensus
/// and journal (`Parts`). They are its transport, where its frames arrive,
/// its ticks, how its syncs wait, what it tells, and its state transfer.
pub struct Joined {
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
    /// How a state transfer crosses.
    pub transfer: Arc<dyn StateTransfer>,
}

/// \[EXTENSION\] The log storage of a replica's database. Its log is its
/// driver's (`GroupLog`), kept in the driver's journal.
///
/// Of a driver given (`of`), the journal is wherever the driver keeps it,
/// and the directory holds no log of its own. On files (`in_files`), the
/// journal is the core's file log in the directory's `log/`, of the
/// database's checksum and encodings, as `ReplicatedLogs` keeps a replica
/// alone's. The driver is then made as the database opens, from what the
/// journal holds, or new, of a new group, as the database is created in
/// its directory. `driver` gives it, to join to the database once opened
/// (`Driver::join`) and run as its job (`DriverJob`).
pub struct GroupLogs {
    driver: Mutex<Option<Arc<Driver>>>,
    files: Option<OnFiles>,
    /// \[EXTENSION\] What opens a journal a host plug-in serves (RULES.md
    /// D272), in place of the file log, if one does.
    journal: Option<OpenJournal>,
    /// That journal, opened to tell whether it holds anything, and kept
    /// for the driver made next.
    opened: Mutex<Option<(Box<dyn Journal>, Recovered)>>,
    /// \[DESIGN\] On files, what makes the driver's journal and consensus
    /// again from them, once its journal was opened (RULES.md D1429).
    remake: Mutex<Option<Remake>>,
}

/// \[EXTENSION\] What opens a replica's journal, and gives what it holds.
pub type OpenJournal = Arc<dyn Fn() -> Result<(Box<dyn Journal>, Recovered)> + Send + Sync>;

/// \[EXTENSION\] How much of the log a driver keeps (RULES.md D57, log
/// retention).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// The bytes of records before the database's last checkpoint the
    /// journal keeps at least. A backup behind by less catches up from the
    /// log, and by more from a state transfer.
    pub bytes: u64,
}

/// What makes a driver on files.
struct OnFiles {
    options: FileLogOptions,
    members: Configuration,
    me: ReplicaId,
    make: Make,
    joined: Joined,
    retention: Retention,
    /// Whether the group is new. If so the consensus of a database created
    /// in its directory is made new (`make` given `None`), not from the
    /// journal, empty, which would recover from the group.
    new_group: bool,
}

impl GroupLogs {
    /// The log storage giving `driver`'s log.
    pub fn of(driver: Arc<Driver>) -> GroupLogs {
        GroupLogs { driver: Mutex::new(Some(driver)), files: None, journal: None, opened: Mutex::new(None), remake: Mutex::new(None) }
    }

    /// \[EXTENSION\] The log storage of replica `me` of `members`, whose
    /// journal is a file log of `options` in the directory's `log/`, its
    /// consensus what `make` makes, its driver joined to `joined`, keeping
    /// the log as `retention` says.
    ///
    /// \[DESIGN\] A replica of a `new_group` is made new (`make` given
    /// `None`) as its database is created in its directory, normal in view
    /// 0 from the start. One of a group that runs is made from its journal,
    /// and, holding none, recovers from the group. A replica that empty
    /// could be a new member, or a member whose journal and files were lost
    /// (RULES.md D57). A database opened, not created, is always made from
    /// its journal. So a node started again over its files, its journal
    /// lost, takes the group's state, whatever it is told.
    pub fn in_files(
        options: FileLogOptions,
        (configuration, me): (&[Member], ReplicaId),
        make: Make,
        (joined, retention): (Joined, Retention),
        new_group: bool,
    ) -> GroupLogs {
        let files = OnFiles { options, members: configuration.to_vec(), me, make, joined, retention, new_group };
        GroupLogs { driver: Mutex::new(None), files: Some(files), journal: None, opened: Mutex::new(None), remake: Mutex::new(None) }
    }

    /// \[EXTENSION\] It, with its journal the one `journal` opens, a host
    /// plug-in's (RULES.md D272), not a file log in the directory.
    #[must_use]
    pub fn with_journal(mut self, journal: OpenJournal) -> GroupLogs {
        self.journal = Some(journal);
        self
    }

    /// The plug-in's journal, opened, or the one kept since `exists`.
    fn plugin_journal(&self, open: &OpenJournal) -> Result<(Box<dyn Journal>, Recovered)> {
        let kept = self.opened.lock().unwrap_or_else(PoisonError::into_inner).take();
        kept.map_or_else(|| open(), Ok)
    }

    /// \[EXTENSION\] The driver, once the database is opened.
    pub fn driver(&self) -> Option<Arc<Driver>> {
        self.driver.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[DESIGN\] What makes the driver's journal and consensus again
    /// from its files, as its node would start, once its database was
    /// opened on files (RULES.md D1429). It is none for a journal a host
    /// plug-in serves, or for a driver given.
    pub fn remake(&self) -> Option<Remake> {
        self.remake.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Keeps what makes the driver again from the file log in `place`'s
    /// `log/`, opened with `options`, as `open` opens it.
    fn keep_remake(&self, files: &OnFiles, place: &StorePlace<'_>, options: FileLogOptions) {
        let (fs, dir, events) = (Arc::clone(place.fs), journal_dir(place), place.events.map(Arc::clone));
        let (hashes, encodings) = (place.formats.hashes.clone(), place.formats.encodings.clone());
        let (members, me, make) = (files.members.clone(), files.me, Arc::clone(&files.make));
        let remake: Remake = Arc::new(move || {
            let (file, _) = FileLog::open(Arc::clone(&fs), &dir, &hashes, &encodings, options.clone())?;
            let log: Arc<dyn Log> = Arc::new(match &events {
                Some(events) => file.telling(Arc::clone(events)),
                None => file,
            });
            let (opened, recovered) = LogJournal::open(log)?;
            let consensus = make(&members, me, Some(recovered.clone()))?;
            let journal: Box<dyn Journal> = Box::new(opened);
            Ok((consensus, journal, recovered))
        });
        *self.remake.lock().unwrap_or_else(PoisonError::into_inner) = Some(remake);
    }

    /// The driver over `journal`, kept in a file log on files, made and
    /// kept. Its consensus is new if the journal was `created` of a new
    /// group. A log storage of a driver given gives that driver.
    fn made(&self, journal: Arc<dyn Log>, created: bool) -> Result<Arc<Driver>> {
        let (journal, recovered) = LogJournal::open(journal)?;
        self.made_of((Box::new(journal), recovered), created)
    }

    /// The driver over `journal`, which holds what it recovered, made and
    /// kept as `made` says.
    fn made_of(&self, (journal, recovered): (Box<dyn Journal>, Recovered), created: bool) -> Result<Arc<Driver>> {
        let mut kept = self.driver.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(driver) = &*kept {
            return Ok(Arc::clone(driver));
        }
        let files = self.files.as_ref().ok_or_else(|| misuse("the log storage has no driver"))?;
        let (first, records, delivered) = (recovered.first, recovered.records.clone(), recovered.delivered);
        let held = (!(created && files.new_group)).then_some(recovered);
        let consensus = (files.make)(&files.members, files.me, held)?;
        let joined = &files.joined;
        let parts = Parts {
            consensus,
            journal,
            first,
            records,
            delivered,
            retain_bytes: files.retention.bytes,
            transport: Arc::clone(&joined.transport),
            inbox: Arc::clone(&joined.inbox),
            ticker: Arc::clone(&joined.ticker),
            wait: Arc::clone(&joined.wait),
            watch: Arc::clone(&joined.watch),
            transfer: Arc::clone(&joined.transfer),
        };
        let driver = Driver::new(parts);
        *kept = Some(Arc::clone(&driver));
        Ok(driver)
    }
}

/// Whether a journal recovered holds anything, a state, a record, or
/// records let go.
fn holds_any(recovered: &Recovered) -> bool {
    recovered.state.is_some() || !recovered.records.is_empty() || recovered.first > Lsn(0)
}

/// The name of `GroupLogs`, for messages and events.
pub const GROUP_LOGS: &str = "group";

impl LogStorage for GroupLogs {
    fn name(&self) -> &'static str {
        GROUP_LOGS
    }

    fn open(&self, place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        if let Some(driver) = self.driver() {
            return Ok(Some(OpenedLog { log: driver.log(), cut: 0 }));
        }
        let Some(files) = &self.files else { return Ok(None) };
        if let Some(open) = &self.journal {
            let opened = self.plugin_journal(open)?;
            if !holds_any(&opened.1) {
                *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = Some(opened);
                return Ok(None);
            }
            return Ok(Some(OpenedLog { log: self.made_of(opened, false)?.log(), cut: 0 }));
        }
        let dir = journal_dir(place);
        if !FileLog::exists(&**place.fs, &dir)? {
            return Ok(None);
        }
        // `place.through` counts in the group's positions, not the
        // journal's, so every segment is checked.
        let (journal, recovery) =
            FileLog::open(Arc::clone(place.fs), &dir, &place.formats.hashes, &place.formats.encodings, files.options.clone())?;
        let driver = self.made(told(journal, place), false)?;
        self.keep_remake(files, place, files.options.clone());
        Ok(Some(OpenedLog { log: driver.log(), cut: recovery.cut }))
    }

    /// On files, whether the directory holds the journal. Of a driver
    /// given, it holds none, as the journal is the driver's.
    fn exists(&self, place: &StorePlace<'_>) -> Result<bool> {
        if self.files.is_none() || self.driver().is_some() {
            return Ok(false);
        }
        if let Some(open) = &self.journal {
            let opened = self.plugin_journal(open)?;
            let held = holds_any(&opened.1);
            *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = Some(opened);
            return Ok(held);
        }
        FileLog::exists(&**place.fs, &journal_dir(place))
    }

    fn create(&self, place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        if let Some(driver) = self.driver() {
            return Ok(driver.log());
        }
        let files = self.files.as_ref().ok_or_else(|| misuse("the log storage has no driver"))?;
        if let Some(open) = &self.journal {
            return Ok(self.made_of(self.plugin_journal(open)?, true)?.log());
        }
        let options = FileLogOptions { pipeline: place.formats.pipeline.clone(), ..files.options.clone() };
        let journal = FileLog::create(Arc::clone(place.fs), &journal_dir(place), Arc::clone(&place.formats.hash), options.clone())?;
        let log = self.made(told(journal, place), true)?.log();
        self.keep_remake(files, place, options);
        Ok(log)
    }
}

impl Core {
    /// Steps the consensus with `input`, an append, and gives the position
    /// it assigned the record, if one. A step that fails once a position
    /// was assigned failed at or after the record's journal write, so the
    /// append is in doubt (`append_in_doubt`, RULES.md D3401).
    fn appending(&mut self, input: Input) -> Result<Option<Lsn>> {
        let stepped = self.step(input);
        let assigned = self.assigned.take();
        match (stepped, assigned) {
            (Ok(()), assigned) => Ok(assigned),
            (Err(e), Some(at)) => Err(append_in_doubt(at, &e)),
            (Err(e), None) => Err(e),
        }
    }

    /// \[EXTENSION\] The database holds every record before `before` in its
    /// files. The log may go through the last position past which the
    /// records before `before` hold at least `retain_bytes` (RULES.md D57).
    fn retain_before(&mut self, before: Lsn) -> Result<()> {
        // The export served is of the checkpoint before this one. It is let
        // go, so the next request takes a fresh one, which a fetcher behind
        // the window can take up the log from.
        self.source = None;
        let end = self.index(before).unwrap_or(0).min(self.marks.len());
        // The last place from which the records to `end` hold the bytes
        // retained, found by halves, as their bytes fall as it moves on.
        let (mut low, mut high) = (0_usize, end);
        while low < high {
            let middle = low.saturating_add(1).midpoint(high);
            if self.marks.between(middle, end) >= self.retain_bytes {
                low = middle;
            } else {
                high = middle.saturating_sub(1);
            }
        }
        if low == 0 {
            return Ok(());
        }
        let through = self.first.0.saturating_add(u64::try_from(low).unwrap_or(u64::MAX));
        self.step(Input::Retain(Lsn(through)))
    }
}
