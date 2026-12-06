//! The driver (RULES.md D55, D57, D1425) through its own seams. A replica
//! alone is driven by jobs of its database's thread manager. Its driver
//! promotes the database, which then writes through the driver's log. The
//! tests also cover what the driver refuses, and the built-in seams.
//! Groups of replicas run it in the simulator (`simulation.rs`,
//! `databases.rs`).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use turborel::db::{Database, LogStorage, OpenOptions, Standby, StorePlace};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel_replication::driver::{Blocking, Inbox, JOB_LABEL, Ticker, Ticks, Unwatched, Wait, Watch};
use turborel_replication::{
    Consensus, Driver, DriverJob, GroupLogs, Input, Journal, LogJournal, Output, Parts, ReplicaEvent, ReplicaId, Role, Transport, Vr,
    WholeFiles,
};
use turborel_test_support::database::rows;

use turborel_test_support::replication::configuration;

use crate::common::options;

mod ended;

/// A transport of a group of one. It sends nothing.
struct Alone([ReplicaId; 1]);

impl Transport for Alone {
    fn send(&self, to: ReplicaId, _frame: &[u8]) -> Result<()> {
        Err(SqlError::new(Code::Api, format!("[TOOL] replica {} is no member", to.0)))
    }
    fn members(&self) -> Vec<ReplicaId> {
        self.0.to_vec()
    }
}

/// A tick at every turn.
struct EveryTurn;

impl Ticker for EveryTurn {
    fn take(&self) -> u64 {
        1_u64
    }
}

/// A sync's wait that moves the driver's inputs on itself.
pub(crate) struct Stepping;

impl Wait for Stepping {
    fn wait(&self, driver: &Arc<Driver>) -> Result<()> {
        driver.step_inputs()
    }
}

/// What a watch was told, as words.
#[derive(Default)]
struct Told(Mutex<Vec<String>>);

impl Watch for Told {
    fn committed(&self, (_, through): (Lsn, Lsn), _log: &[turborel_replication::Record]) {
        self.0.lock().unwrap().push(format!("committed {}", through.0));
    }
    fn serving(&self, view: u64) {
        self.0.lock().unwrap().push(format!("serving {view}"));
    }
    fn stopped(&self) {
        self.0.lock().unwrap().push("stopped".to_owned());
    }
    fn outcome(&self, at: Lsn, _record: &[u8], kept: Option<bool>) {
        self.0.lock().unwrap().push(format!("outcome {} {kept:?}", at.0));
    }
    fn event(&self, event: &ReplicaEvent) {
        self.0.lock().unwrap().push(format!("{event:?}"));
    }
}

/// `told` as a watch.
fn watched(told: &Arc<Told>) -> Arc<dyn Watch> {
    told.clone()
}

/// The parts of a driver of `consensus`, alone, its journal in memory.
pub(crate) fn parts(consensus: Box<dyn Consensus>, wait: Arc<dyn Wait>, watch: Arc<dyn Watch>) -> Parts {
    let (journal, _) = LogJournal::open(Arc::new(MemoryLog::new())).unwrap();
    let transport = Arc::new(Alone([ReplicaId(1_u32)]));
    Parts {
        consensus,
        journal: Box::new(journal),
        first: Lsn(0),
        records: Vec::new(),
        delivered: Lsn(0),
        retain_bytes: u64::MAX,
        transport,
        inbox: Arc::default(),
        ticker: Arc::new(EveryTurn),
        wait,
        watch,
        transfer: Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), std::path::PathBuf::from("/transfer"))),
    }
}

/// A database opened from `fs` to follow `driver`'s log.
fn opened(fs: &Arc<dyn FileSystem>, driver: &Arc<Driver>) -> (Database, Lsn) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(driver)))).unwrap();
    let holds = db.open_following(fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    (db, holds)
}

/// Verifies: [DESIGN] RULES.md D55, D57. A replica alone has its driver
/// run as jobs of its database, `turborel-replica` shown among its jobs.
/// Run as the policy says, the jobs promote the database. It then takes
/// SQL through the driver's log, a commit waiting for the consensus to
/// commit it. The watch is told of the service and of each commit.
#[test]
fn a_driver_job_serves_its_database() {
    let told = Arc::new(Told::default());
    let vr = Box::new(Vr::new(&configuration(&[ReplicaId(1_u32)]), ReplicaId(1_u32), options()).unwrap());
    let driver = Driver::new(parts(vr, Arc::new(Stepping), watched(&told)));
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, holds) = opened(&fs, &driver);
    assert_eq!(holds, Lsn(0_u64));
    driver.join(holds).unwrap();
    let job = DriverJob::add(&db, &driver, Duration::from_millis(10_u64)).unwrap();
    assert!(db.jobs().iter().any(|j| j.label == JOB_LABEL));
    for _ in 0_u32..20_u32 {
        db.request_job(job, Duration::ZERO);
        db.run_due().unwrap();
    }
    assert_eq!(driver.serving(), Some(0_u64));
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT K FROM T").unwrap(), ["1"]);
    let log = driver.log();
    assert!(log.end().0 > 2_u64 && log.read_at(Lsn(1_u64)).unwrap().is_some() && log.read_at(log.end()).unwrap().is_none());
    assert_eq!(log.read_from(Lsn(1_u64)).count(), usize::try_from(log.end().0 - 1_u64).unwrap());
    assert!(!log.capabilities().durable, "as its journal, in memory");
    log.truncate_before(log.end()).unwrap();
    assert_eq!(log.sync(log.end()).err().map(|e| e.code), Some(Code::Api), "no position yet");
    let words = told.0.lock().unwrap().clone();
    assert!(words.contains(&"serving 0".to_owned()) && words.iter().any(|w| w.starts_with("committed")), "{words:?}");
}

/// Verifies: [DESIGN] RULES.md D55, D57 [VRR §4.3]. A replica alone made
/// again from a journal holding another primary's log and no state, with
/// a transaction of it left open. It recovers at once, alone, in view 0.
/// Its jobs deliver the log to its database, which follows, then promote
/// it. The transaction left open wrote past the records a transaction
/// holds (RULES.md D470), so its records are in the log. The promotion's
/// abort record of it is synced on the thread carrying out the database's
/// work (D1425), where the built-in wait moves the driver's inputs on
/// itself. The database holds the row committed, not the one left open,
/// and serves.
#[test]
fn a_promotion_syncs_on_the_drivers_own_thread() {
    let source = Arc::new(MemoryLog::new());
    let primary = Database::new();
    let logged: Arc<dyn Log> = source.clone();
    primary.set_log(logged).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER) CREATE TABLE U (V CHARACTER(1000))").unwrap();
    let s = primary.session("APP");
    s.run("INSERT INTO T VALUES (1)").unwrap();
    s.commit().unwrap();
    s.run("INSERT INTO T VALUES (2)").unwrap();
    // Past the 1 MiB a transaction holds, its records are written open.
    for _ in 0_u32..1200_u32 {
        s.run("INSERT INTO U VALUES ('X')").unwrap();
    }
    let records: Vec<turborel_replication::Record> = source.read_from(Lsn(0_u64)).map(|r| r.unwrap().1.into()).collect();
    let (mut journal, _) = LogJournal::open(Arc::new(MemoryLog::new())).unwrap();
    for (i, record) in records.iter().enumerate() {
        journal.persist(Lsn(u64::try_from(i).unwrap() + 1_u64), record).unwrap();
    }
    journal.sync().unwrap();
    let recovered = turborel_replication::Recovered { records: records.clone(), ..turborel_replication::Recovered::default() };
    let vr = Box::new(Vr::restart(&configuration(&[ReplicaId(1_u32)]), ReplicaId(1_u32), options(), recovered, 1_u64).unwrap());
    let wait = Arc::new(Blocking { most: Duration::from_millis(1_u64) });
    let parts = Parts {
        consensus: vr,
        journal: Box::new(journal),
        first: Lsn(0),
        records,
        retain_bytes: u64::MAX,
        wait,
        ..parts(Box::new(Scripted(Vec::new())), Arc::new(Stepping), Arc::new(Unwatched))
    };
    let driver = Driver::new(parts);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, holds) = opened(&fs, &driver);
    driver.join(holds).unwrap();
    let job = DriverJob::add(&db, &driver, Duration::from_millis(10_u64)).unwrap();
    for _ in 0_u32..100_u32 {
        db.request_job(job, Duration::ZERO);
        db.run_due().unwrap();
    }
    assert_eq!(driver.serving(), Some(0_u64));
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T").unwrap(), ["1"]);
    let log = driver.log();
    let last = log.read_at(Lsn(log.end().0 - 1_u64)).unwrap().unwrap();
    let decoded = turborel::log::record::Record::decode(&last, &turborel::value::types::TypeRegistry::default()).unwrap();
    assert!(matches!(decoded.change, turborel::log::record::Change::Abort { .. }), "{decoded:?}");
    drop(s);
}

/// A consensus that answers each tick with the next of its outputs.
struct Scripted(Vec<Output>);

impl Consensus for Scripted {
    fn name(&self) -> &'static str {
        "scripted"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        if input == Input::Tick && !self.0.is_empty() {
            out.push(self.0.remove(0));
        }
    }
}

/// What a `Counted` standby does while it is promoted.
type Promoting = Box<dyn Fn() + Send + Sync>;

/// A standby that holds nothing and counts its calls, doing what it was
/// given, if anything, while it is promoted.
#[derive(Default)]
pub(crate) struct Counted(AtomicU64, Option<Promoting>);

impl Standby for Counted {
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        self.0.fetch_add(1_u64, Ordering::SeqCst);
        Ok(records.last().transpose()?.map_or(Lsn(0_u64), |(at, _)| at))
    }
    fn promote(&self, _log: Arc<dyn Log>) -> Result<()> {
        self.0.fetch_add(1_u64, Ordering::SeqCst);
        if let Some(promoting) = &self.1 {
            promoting();
        }
        Ok(())
    }
    fn retire(&self) -> Result<()> {
        self.0.fetch_add(1_u64, Ordering::SeqCst);
        Ok(())
    }
    fn depose(&self) -> Result<()> {
        Ok(())
    }
    fn export(&self) -> Result<Box<dyn turborel::db::StateSource>> {
        Err(SqlError::new(Code::Api, "[TOOL] nothing to export"))
    }
    fn import(&self, _: Box<dyn turborel::db::StateSource>) -> Result<Lsn> {
        Err(SqlError::new(Code::Api, "[TOOL] nothing to import"))
    }
    fn reopen(&self) -> Result<Lsn> {
        self.0.fetch_add(1_u64, Ordering::SeqCst);
        Ok(Lsn(0_u64))
    }
}

/// A driver of `outputs`, one a tick, told to `told`.
fn scripted(outputs: Vec<Output>, told: &Arc<Told>) -> Arc<Driver> {
    Driver::new(parts(Box::new(Scripted(outputs)), Arc::new(Stepping), watched(told)))
}

/// Verifies: [DESIGN] RULES.md D57, D3804. The driver carries out its
/// consensus's outputs as the crate's contract says. A role begun
/// promotes its database once it holds the log, and an end of it deposes
/// and opens it again. Events are told. An outcome of a record it did not
/// append fails it (SQLCODE -910), and it takes nothing after. A primary
/// whose database lacks the log waits to serve, the driver going on. A frame to a replica its transport does not link
/// is dropped. An append while it serves no primary is refused as a
/// connection lost (SQLSTATE 08006, RULES.md D1491), so its client
/// connects again.
#[test]
fn a_driver_carries_out_its_consensus() {
    let told = Arc::new(Told::default());
    let standby = Counted::default();
    let event = Output::Event(ReplicaEvent::ViewChanged { view: 1_u64, primary: ReplicaId(1_u32) });
    let driver = scripted(vec![Output::Role(Role::Primary { view: 1_u64 }), Output::Role(Role::Backup), event], &told);
    let refused = driver.log().append(b"r").err().map(|e| (e.code, e.state));
    assert_eq!(refused, Some((Code::Connection, Some(SqlState::CONNECTION_FAILURE))), "not serving: a connection lost");
    for _ in 0_u32..3_u32 {
        driver.turn(&standby).unwrap();
    }
    assert_eq!(standby.0.load(Ordering::SeqCst), 2_u64, "promoted, then opened again");
    assert_eq!(told.0.lock().unwrap().len(), 3_usize, "serving, stopped, and the event");

    let dropped = scripted(vec![Output::Send { to: ReplicaId(2_u32), frame: Vec::new().into() }], &told);
    dropped.turn(&standby).unwrap();
    assert!(dropped.failed().is_none(), "a frame to a replica the transport does not link is dropped");
    let failed = scripted(vec![Output::Outcome { at: Lsn(1_u64), kept: Some(true) }], &told);
    assert_eq!(failed.turn(&standby).err().map(|e| e.code), Some(Code::Api), "an outcome of no record appended");
    assert!(failed.failed().is_some());
    assert_eq!(failed.turn(&standby).err().map(|e| e.code), Some(Code::Api), "it takes nothing after");
    let behind = scripted(
        vec![Output::Persist { at: Lsn(1_u64), record: b"r".as_slice().into() }, Output::Role(Role::Primary { view: 0_u64 })],
        &told,
    );
    behind.turn(&standby).unwrap();
    behind.turn(&standby).unwrap();
    assert!(behind.failed().is_none(), "its database lacks the log, so it waits to serve (RULES.md D3804)");
    assert_eq!(behind.serving(), None);
    let halted = scripted(Vec::new(), &told);
    halted.halt(SqlError::new(Code::Io, "[TOOL] stopped"));
    assert_eq!((halted.serving(), halted.log().sync(Lsn(1_u64)).err().map(|e| e.code)), (None, Some(Code::Io)));
}

/// Verifies: [DESIGN] RULES.md D3804. A replica made primary while its
/// database holds less than the log it took over waits to serve, and once
/// a delivery gives its database the rest it is promoted, told as serving,
/// with no install between. Regression test (R-TEST-7): the promotion
/// failed the driver (SQLCODE -910), and nothing asked it again.
#[test]
fn a_primary_waiting_for_its_log_serves_once_a_delivery_gives_it() {
    let told = Arc::new(Told::default());
    let standby = Counted::default();
    let record = b"r".as_slice();
    let driver = scripted(
        vec![
            Output::Persist { at: Lsn(1_u64), record: record.into() },
            Output::Role(Role::Primary { view: 1_u64 }),
            Output::Deliver { through: Lsn(1_u64) },
        ],
        &told,
    );
    driver.turn(&standby).unwrap();
    driver.turn(&standby).unwrap();
    assert!(driver.failed().is_none(), "{:?}", driver.failed());
    assert_eq!(driver.serving(), None, "its database lacks the log, so it waits");
    assert_eq!(standby.0.load(Ordering::SeqCst), 0_u64, "neither given nor promoted yet");
    driver.turn(&standby).unwrap();
    assert!(driver.failed().is_none(), "{:?}", driver.failed());
    assert_eq!(standby.0.load(Ordering::SeqCst), 2_u64, "given the record, then promoted");
    assert_eq!(driver.serving(), Some(1_u64));
    assert!(told.0.lock().unwrap().iter().any(|t| t == "serving 1"), "told as serving");
}

/// Verifies: [DESIGN] RULES.md D57. A state transfer's request to a
/// replica the transport does not link is dropped as a frame lost, as
/// any other frame to it is. The fetch asks again at the next tick, and
/// the driver goes on. Regression test (R-TEST-7). The fetch sent its
/// requests past the drop of a frame to no member, so a fetch from a
/// replica a reconfiguration had just let go halted the driver.
#[test]
fn a_state_transfer_request_to_no_member_is_a_frame_lost() {
    let told = Arc::new(Told::default());
    let standby = Counted::default();
    let fetching = scripted(vec![Output::FetchState { from: ReplicaId(2_u32) }], &told);
    for _ in 0_u32..3_u32 {
        fetching.turn(&standby).unwrap();
    }
    assert!(fetching.failed().is_none(), "the fetch's requests are frames lost");
}

/// The failure a test stops a driver with.
fn stopped() -> SqlError {
    SqlError::new(Code::Io, "[TOOL] stopped")
}

/// Verifies: [EXTENSION] RULES.md D1225, D57. A driver settled is halted,
/// and its turn in flight on another thread has ended before `settle`
/// returns. A promotion that began before, and lasts past the halt, is
/// done by then, and the turn then fails as the driver was halted. With
/// no turn in flight, or called from within the turn itself, it returns
/// at once. These are the pairs of R-TEST-8, a thread carrying out or
/// none, and another thread or this one. Regression test (R-TEST-7). A
/// node's stop halted its driver and deposed its database while the
/// driver's job was still promoting or opening it again. That left it
/// serving or following, so its close asked the halted log for a
/// checkpoint and failed with "the node stopped". The test fails without
/// the wait.
#[test]
fn a_driver_settled_waits_for_its_turn_in_flight() {
    let told = Arc::new(Told::default());
    let idle = scripted(Vec::new(), &told);
    idle.settle(stopped());
    assert_eq!(idle.failed().map(|e| e.code), Some(Code::Io), "no turn in flight: halted, at once");

    let serve = || vec![Output::Role(Role::Primary { view: 1_u64 })];
    let driver = scripted(serve(), &told);
    let (begun, done) = (Arc::new(AtomicU64::new(0_u64)), Arc::new(AtomicU64::new(0_u64)));
    let promoting: Promoting = {
        let (halted, begun, done) = (Arc::clone(&driver), Arc::clone(&begun), Arc::clone(&done));
        Box::new(move || {
            begun.store(1_u64, Ordering::SeqCst);
            while halted.failed().is_none() {
                std::thread::sleep(Duration::from_millis(1_u64));
            }
            // Long enough that a stop not waiting has returned meanwhile.
            std::thread::sleep(Duration::from_millis(100_u64));
            done.store(1_u64, Ordering::SeqCst);
        })
    };
    let standby = Counted(AtomicU64::new(0_u64), Some(promoting));
    let turning = {
        let turned = Arc::clone(&driver);
        std::thread::spawn(move || turned.turn(&standby).err().map(|e| e.code))
    };
    while begun.load(Ordering::SeqCst) == 0_u64 {
        std::thread::sleep(Duration::from_millis(1_u64));
    }
    driver.settle(stopped());
    assert_eq!(done.load(Ordering::SeqCst), 1_u64, "the promotion in flight ended before the driver settled");
    assert_eq!(turning.join().unwrap(), Some(Code::Io), "its turn fails, the driver halted");

    let own = scripted(serve(), &told);
    let within = Arc::clone(&own);
    let settling = Counted(AtomicU64::new(0_u64), Some(Box::new(move || within.settle(stopped()))));
    assert_eq!(own.turn(&settling).err().map(|e| e.code), Some(Code::Io), "from within its turn, it waits for none");
}

/// Verifies: [DESIGN] RULES.md D57. The built-in seams. An inbox gives its
/// frames in order, once, and lets them go. Ticks of an hour are none yet,
/// and ticks count from the first turn. The blocking wait, off the thread
/// carrying out the driver's effects, waits for the driver to move on and
/// returns. A watch tells nothing. The group's log storage keeps no log in
/// the directory.
#[test]
fn the_built_in_seams() {
    let inbox = Inbox::default();
    inbox.push(ReplicaId(2_u32), b"a".to_vec());
    inbox.push(ReplicaId(3_u32), b"b".to_vec());
    assert_eq!(inbox.take(), [(ReplicaId(2_u32), b"a".to_vec()), (ReplicaId(3_u32), b"b".to_vec())]);
    inbox.push(ReplicaId(2_u32), b"c".to_vec());
    inbox.wait(Duration::from_millis(1_u64));
    inbox.clear();
    assert_eq!(inbox.take(), []);
    inbox.wait(Duration::from_millis(1_u64));

    let ticks = Ticks::every(Duration::from_secs(3600_u64));
    assert_eq!((ticks.take(), ticks.interval()), (0_u64, Duration::from_secs(3600_u64)));
    let opening = Ticks::every(Duration::from_nanos(1_u64));
    std::thread::sleep(Duration::from_millis(1_u64));
    assert_eq!(opening.take(), 0_u64, "the time before the first turn is no ticks");
    std::thread::sleep(Duration::from_millis(1_u64));
    assert!(opening.take() > 0_u64, "they count from it");

    let unwatched = Unwatched;
    unwatched.committed((Lsn(0_u64), Lsn(1_u64)), &[]);
    unwatched.serving(0_u64);
    unwatched.stopped();
    unwatched.outcome(Lsn(1_u64), b"r", Some(true));
    unwatched.event(&ReplicaEvent::AppendRefused);
    let driver =
        Driver::new(parts(Box::new(Scripted(Vec::new())), Arc::new(Blocking { most: Duration::from_millis(1_u64) }), Arc::new(Unwatched)));
    Blocking { most: Duration::from_millis(1_u64) }.wait(&driver).unwrap();
    assert!(format!("{driver:?}").contains("Driver"));

    let storage = GroupLogs::of(Arc::clone(&driver));
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let formats = turborel::db::FileFormats::of(turborel_test_support::database::crc32c());
    let place = StorePlace::new(&fs, Path::new("/db"), &formats);
    assert!(!storage.exists(&place).unwrap());
    assert_eq!(storage.open(&place).unwrap().map(|o| o.log.end()), Some(Lsn(1_u64)));
    assert_eq!(storage.create(&place).unwrap().end(), Lsn(1_u64));
    assert_eq!(storage.name(), "group");
}

/// Verifies: [EXTENSION] RULES.md D57, D1413. A driver that delivered the
/// records committed to its database records so in its journal, and its
/// log tells it (`Log::committed`). Its replica made again from that
/// journal, after a crash, has its database open holding those records,
/// before any turn gives them again. Regression test (R-TEST-7). The
/// database opened again held nothing its last checkpoint did not, its
/// users and rows gone until its group gave them again.
#[test]
fn a_database_opened_again_holds_what_its_driver_delivered() {
    let (records, through) = two_rows();
    let outputs: Vec<Output> = persisted(&records).chain([Output::Deliver { through }]).collect();
    let kept: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (journal, _) = LogJournal::open(Arc::clone(&kept)).unwrap();
    let driver =
        Driver::new(Parts { journal: Box::new(journal), ..parts(Box::new(Scripted(outputs)), Arc::new(Stepping), Arc::new(Unwatched)) });
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, holds) = opened(&fs, &driver);
    driver.join(holds).unwrap();
    for _ in 0..=records.len() {
        driver.turn(&db).unwrap();
    }
    assert_eq!(rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
    assert_eq!(driver.log().committed(), through);
    drop((db, driver));
    holds_again(&fs, kept, through);
}

/// Verifies: [EXTENSION] RULES.md D1413. A primary's driver records in its
/// journal the records its own database wrote that the group committed,
/// so its replica made again from that journal, after a crash, has its
/// database open holding them. Regression test (R-TEST-7). A primary
/// killed and started again served its last checkpoint, an empty database.
#[test]
fn a_primary_opened_again_holds_what_its_group_committed() {
    let (records, through) = two_rows();
    let outputs: Vec<Output> = persisted(&records).chain([Output::Committed(through)]).collect();
    let kept: Arc<dyn Log> = Arc::new(MemoryLog::new());
    let (journal, _) = LogJournal::open(Arc::clone(&kept)).unwrap();
    let driver =
        Driver::new(Parts { journal: Box::new(journal), ..parts(Box::new(Scripted(outputs)), Arc::new(Stepping), Arc::new(Unwatched)) });
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (db, holds) = opened(&fs, &driver);
    driver.join(holds).unwrap();
    for _ in 0..=records.len() {
        driver.turn(&db).unwrap();
    }
    assert_eq!(driver.log().committed(), through);
    drop((db, driver));
    holds_again(&fs, kept, through);
}

/// The records of a database of schema APP whose table T was given rows 1
/// and 2, each committed, and the position of the last.
fn two_rows() -> (Vec<Vec<u8>>, Lsn) {
    let source = Arc::new(MemoryLog::new());
    let primary = Database::new();
    let logged: Arc<dyn Log> = source.clone();
    primary.set_log(logged).unwrap();
    primary.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = primary.session("APP");
    for k in ["1", "2"] {
        s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
        s.commit().unwrap();
    }
    let records: Vec<Vec<u8>> = source.read_from(Lsn(0_u64)).map(|r| r.unwrap().1).collect();
    let through = Lsn(u64::try_from(records.len()).unwrap());
    (records, through)
}

/// Each of `records` persisted, the first at 1.
fn persisted(records: &[Vec<u8>]) -> impl Iterator<Item = Output> + '_ {
    records
        .iter()
        .enumerate()
        .map(|(i, record)| Output::Persist { at: Lsn(u64::try_from(i).unwrap() + 1_u64), record: record.clone().into() })
}

/// A replica made again from the journal `kept` has its database open
/// holding rows 1 and 2, through `through`, before any turn.
fn holds_again(fs: &Arc<dyn FileSystem>, kept: Arc<dyn Log>, through: Lsn) {
    let (kept_journal, recovered) = LogJournal::open(kept).unwrap();
    assert_eq!(recovered.delivered, through);
    let made = Parts {
        journal: Box::new(kept_journal),
        records: recovered.records.clone(),
        delivered: recovered.delivered,
        ..parts(Box::new(Scripted(Vec::new())), Arc::new(Stepping), Arc::new(Unwatched))
    };
    let again = Driver::new(made);
    let (reopened, held) = opened(fs, &again);
    assert_eq!(held, through, "through what it was given");
    assert_eq!(rows(&reopened.session("APP"), "SELECT K FROM T ORDER BY K").unwrap(), ["1", "2"]);
}

/// Ticks a test makes due, as of a process paused while time passes.
#[derive(Default)]
struct Due(AtomicU64);

impl Ticker for Due {
    fn take(&self) -> u64 {
        self.0.swap(0_u64, Ordering::AcqRel)
    }
    fn ticks_now(&self, taken: u64) -> u64 {
        taken.saturating_add(self.0.load(Ordering::Acquire))
    }
}

/// Verifies: [DESIGN] RULES.md D1417. A replica shows itself primary, its
/// reads confirmed, only while it serves within its lease. The ticks due
/// while its driver had no turn are counted. Regression test (R-TEST-7).
/// A node opened again in the view it persisted, which names it primary,
/// showed itself PRIMARY and answered as one before it served. A primary
/// paused past its lease served a read at once on resuming.
#[test]
fn a_primary_shows_itself_only_while_it_serves_within_its_lease() {
    let told = Arc::new(Told::default());
    let standby = Counted::default();
    let due = Arc::new(Due::default());
    let script = vec![Output::Lease { ticks: 3_u64 }, Output::Role(Role::Primary { view: 1_u64 })];
    let ticker: Arc<dyn Ticker> = Arc::<Due>::clone(&due);
    let driver = Driver::new(Parts { ticker, ..parts(Box::new(Scripted(script)), Arc::new(Stepping), watched(&told)) });
    assert_eq!(driver.confirmed_view(), None, "not serving, whatever view it knows");
    for _ in 0_u32..2_u32 {
        due.0.store(1_u64, Ordering::Release);
        driver.turn(&standby).unwrap();
    }
    assert_eq!(driver.confirmed_view(), Some(1_u64), "serving within its lease");
    due.0.store(2_u64, Ordering::Release);
    assert!(!driver.confirms_reads(), "paused past its lease, before its driver's next turn");
    assert_eq!(driver.confirmed_view(), None);
}

/// Verifies: [DESIGN] RULES.md D1431. A replica's removal is told only
/// once its database is retired. Regression test (R-TEST-7). A replica
/// removed was told so, its server logging it removed, while its database
/// still served reads, as the retirement waits for the database's job
/// (D1425).
#[test]
fn a_replica_is_told_removed_only_once_its_database_is_retired() {
    let told = Arc::new(Told::default());
    let driver = scripted(vec![Output::Retire, Output::Event(ReplicaEvent::Removed)], &told);
    let standby = Counted::default();
    for _ in 0_u32..2_u32 {
        driver.step_inputs().unwrap();
    }
    assert!(!told.0.lock().unwrap().iter().any(|e| e == "Removed"), "not told before its database is retired");
    driver.turn(&standby).unwrap();
    assert_eq!(standby.0.load(Ordering::SeqCst), 1_u64, "retired");
    assert!(told.0.lock().unwrap().iter().any(|e| e == "Removed"), "told once it is");
}
