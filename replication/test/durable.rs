//! A replica whose journal's sync waits a long while on its disk (RULES.md
//! D1635 to D1637). The sync is waited for with no lock of the driver
//! held, on a job of its own, so the driver's ticks, a primary's
//! heartbeats and its database's appends go on meanwhile. A record whose
//! position is truncated while its sync flies waits for the next sync.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use turborel::db::{Database, OpenOptions};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::Result;
use turborel::log::{FileLog, FileLogOptions, Log, LogCapabilities, Lsn, MemoryLog, Records};
use turborel::threads::{JobPolicy, JobState};
use turborel_replication::driver::{Blocking, SYNC_LABEL, Ticker, Unwatched};
use turborel_replication::{
    Consensus, Driver, DriverJob, GroupLogs, Input, Journal, LogJournal, Output, Parts, ReplicaId, Role, Transport, Vr, WholeFiles,
};
use turborel_test_support::database::crc32c;
use turborel_test_support::held::HeldSyncs;
use turborel_test_support::volatile::VolatileFileSystem;

use crate::common::{config, options};

/// The longest a test waits for a call that must not block. It only turns
/// a hang into a failure (R-TEST-5).
const MOST: Duration = Duration::from_secs(10_u64);

/// A log in memory whose syncs wait while it is shut, counting those that
/// began, as a slow disk's do.
#[derive(Default)]
struct Gated {
    log: MemoryLog,
    /// Whether it is shut, and the syncs begun.
    state: Mutex<(bool, u64)>,
    changed: Condvar,
}

impl Gated {
    /// Shut, its syncs waiting.
    fn shut() -> Arc<Gated> {
        let gated = Arc::new(Gated::default());
        gated.state.lock().unwrap().0 = true;
        gated
    }

    /// Lets its syncs go on, and every one from now on.
    fn open(&self) {
        self.state.lock().unwrap().0 = false;
        self.changed.notify_all();
    }

    /// The syncs begun.
    fn syncs(&self) -> u64 {
        self.state.lock().unwrap().1
    }

    /// Waits until `syncs` syncs began, and tells whether they did.
    fn began(&self, syncs: u64) -> bool {
        let state = self.state.lock().unwrap();
        let (state, _) = self.changed.wait_timeout_while(state, MOST, |s| s.1 < syncs).unwrap();
        state.1 >= syncs
    }
}

impl Log for Gated {
    fn capabilities(&self) -> LogCapabilities {
        self.log.capabilities()
    }
    fn append(&self, record: &[u8]) -> Result<Lsn> {
        self.log.append(record)
    }
    fn sync(&self, through: Lsn) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.1 += 1;
        self.changed.notify_all();
        drop(self.changed.wait_while(state, |s| s.0).unwrap_or_else(PoisonError::into_inner));
        self.log.sync(through)
    }
    fn read_from(&self, from: Lsn) -> Records<'_> {
        self.log.read_from(from)
    }
    fn truncate_before(&self, before: Lsn) -> Result<()> {
        self.log.truncate_before(before)
    }
    fn end(&self) -> Lsn {
        self.log.end()
    }
    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        self.log.bytes_between(from, to)
    }
}

/// A consensus that sends replica 2 a heartbeat and persists a record at
/// each tick, and serves as primary of view 1 from its first if it
/// `leads`. Each record appended is persisted after the last, and each
/// `Persisted` is kept.
struct Beating {
    leads: bool,
    op: u64,
    persisted: Arc<Mutex<Vec<Lsn>>>,
}

impl Consensus for Beating {
    fn name(&self) -> &'static str {
        "beating"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        if let Input::Append(record) = input {
            self.op += 1;
            out.extend([Output::Assigned(Lsn(self.op)), Output::Persist { at: Lsn(self.op), record }]);
        } else if let Input::Persisted(at) = input {
            self.persisted.lock().unwrap().push(at);
        } else if matches!(input, Input::Tick | Input::LateTick) {
            if self.op == 0 && self.leads {
                out.push(Output::Role(Role::Primary { view: 1_u64 }));
            }
            self.op += 1;
            out.push(Output::Persist { at: Lsn(self.op), record: b"beat".as_slice().into() });
            out.push(Output::Send { to: ReplicaId(2_u32), frame: vec![7_u8].into() });
        }
    }
}

/// A transport of replicas 1 and 2 that counts the heartbeats sent, the
/// driver's own frames of room aside.
#[derive(Default)]
struct Counted(AtomicU64);

impl Transport for Counted {
    fn send(&self, _to: ReplicaId, frame: &[u8]) -> Result<()> {
        if frame == [7_u8] {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
    fn members(&self) -> Vec<ReplicaId> {
        vec![ReplicaId(1_u32), ReplicaId(2_u32)]
    }
}

/// A tick at every turn.
struct EveryTurn;

impl Ticker for EveryTurn {
    fn take(&self) -> u64 {
        1_u64
    }
}

/// A driver of a `Beating` consensus that `leads` or not, its journal in
/// `log`, with the frames it sends and the `Persisted` it was told.
fn beating(log: &Arc<Gated>, leads: bool) -> (Arc<Driver>, Arc<Counted>, Arc<Mutex<Vec<Lsn>>>) {
    let persisted = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::new(Counted::default());
    let gated: Arc<Gated> = Arc::clone(log);
    let gated: Arc<dyn Log> = gated;
    let (journal, _) = LogJournal::open(gated).unwrap();
    let consensus = Box::new(Beating { leads, op: 0, persisted: Arc::clone(&persisted) });
    (driven(consensus, Box::new(journal), &sent), sent, persisted)
}

/// A driver of `consensus` and `journal`, a tick at each turn, sending by
/// `sent`.
fn driven(consensus: Box<dyn Consensus>, journal: Box<dyn Journal>, sent: &Arc<Counted>) -> Arc<Driver> {
    Driver::new(Parts {
        consensus,
        journal,
        first: Lsn(0_u64),
        records: Vec::new(),
        delivered: Lsn(0_u64),
        retain_bytes: u64::MAX,
        transport: Arc::<Counted>::clone(sent),
        inbox: Arc::default(),
        ticker: Arc::new(EveryTurn),
        wait: Arc::new(Blocking { most: Duration::from_millis(1_u64) }),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/transfer"))),
    })
}

/// What `call` gives, called on a thread of its own, or none if it gives
/// nothing within `MOST`.
fn within<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (told, answer) = mpsc::channel();
    thread::spawn(move || drop(told.send(call())));
    answer.recv_timeout(MOST).ok()
}

/// Verifies: [DESIGN] RULES.md D1635 [VRR §4.1]. A primary's driver takes
/// a tick, persisting a record, without syncing its journal. While the
/// sync of that record waits on the disk, the driver takes thirty ticks
/// more, each sending its heartbeat and persisting a record, and its
/// database appends a record, given the next position. No record is told
/// durable until the sync returns. Then the first is, and the rest at the
/// next sync, in order. Regression test (R-TEST-7). The sync was waited
/// for under the driver's lock, on the thread taking its ticks, so a
/// primary writing on a slow disk sent nothing for longer than a view
/// timeout and its backups gave it up.
#[test]
fn a_primary_beats_and_appends_while_its_journal_syncs() {
    let log = Gated::shut();
    let (driver, sent, persisted) = beating(&log, true);
    let first = Arc::clone(&driver);
    let ticked = within(move || first.move_inputs().is_ok());
    let syncing = {
        let durable = Arc::clone(&driver);
        thread::spawn(move || durable.move_durable())
    };
    let began = log.began(1);
    let ticking = Arc::clone(&driver);
    let meanwhile = within(move || {
        for _ in 0_u32..30_u32 {
            ticking.move_inputs()?;
        }
        ticking.log().append(b"appended")
    });
    let told = persisted.lock().unwrap().clone();
    log.open();
    assert_eq!(ticked, Some(true), "a tick syncs nothing");
    assert!(began, "the sync waits on the disk");
    assert_eq!(meanwhile.map(Result::ok), Some(Some(Lsn(32_u64))), "ticks and an append while the sync waits");
    assert_eq!(sent.0.load(Ordering::SeqCst), 31_u64, "a heartbeat at each tick");
    assert!(told.is_empty(), "nothing durable while its sync waits: {told:?}");
    syncing.join().unwrap().unwrap();
    assert_eq!(*persisted.lock().unwrap(), [Lsn(1_u64)], "the record the sync was for");
    driver.move_durable().unwrap();
    assert_eq!(*persisted.lock().unwrap(), (1_u64..=32_u64).map(Lsn).collect::<Vec<_>>(), "the rest, in order");
}

/// Verifies: [DESIGN] RULES.md D1635, D1425, D55. A driver's jobs
/// (`DriverJob::add`). The one moving its inputs on returns while the
/// journal's sync would wait on the disk, as it syncs nothing, and asks
/// for `turborel-replica-sync`, which makes the journal durable once the
/// disk lets it. Regression test (R-TEST-7). The job moving the inputs on
/// synced the journal itself, so a slow disk held its next tick.
#[test]
fn a_drivers_journal_is_made_durable_on_its_own_job() {
    let log = Gated::shut();
    let (driver, _, persisted) = beating(&log, false);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    // A tick an hour, so the job runs once alone, as asked.
    let job = DriverJob::add(&db, &driver, Duration::from_secs(3_600_u64)).unwrap();
    let turned = db.clone();
    let turn = within(move || {
        turned.request_job(job, Duration::ZERO);
        turned.run_due().is_ok()
    });
    let sync = db.jobs().into_iter().find(|j| j.label == SYNC_LABEL).map(|j| (j.state, j.runs));
    log.open();
    assert_eq!(turn, Some(true), "the inputs' job synced nothing");
    assert_eq!(sync, Some((JobState::Due, 0_u64)), "the sync asked for, on its own job");
    assert!(persisted.lock().unwrap().is_empty(), "nothing durable yet");
    db.run_due().unwrap();
    assert_eq!(*persisted.lock().unwrap(), [Lsn(1_u64)], "made durable on its job");
}

/// A record of `n` bytes.
fn record(n: u8) -> Vec<u8> {
    vec![n; usize::from(n)]
}

/// Begins a sync of `journal`, then has `meanwhile` done to it before the
/// sync's wait returns, and returns what the sync's end tells durable.
fn flown(journal: &mut LogJournal, meanwhile: impl FnOnce(&mut LogJournal)) -> Vec<Lsn> {
    let wait = journal.begin_sync().unwrap().unwrap();
    meanwhile(journal);
    wait().unwrap();
    journal.end_sync()
}

/// Verifies: [DESIGN] RULES.md D1636, D1635 [VRR §4.1]. A sync begun and
/// waited for apart tells durable the records written before it began. A
/// record whose position is truncated while its sync flies, or with a
/// retention written meanwhile, is not told then, as the record written
/// again there may not be durable. The next sync tells it and the one
/// written after, in order. A sync made at once while one flies, as
/// writing the protocol's state makes it, tells the records of both, and
/// the one flying then tells none again, and so does a flush that writes
/// nothing new, syncing the records flying first. Regression test (R-TEST-7), of a
/// defect the fix of D1635 would have made. A record's position written
/// again while its sync flew was told durable by the first sync's end.
#[test]
fn a_record_truncated_while_its_sync_flies_waits_for_the_next() {
    let log = Arc::new(Gated::default());
    let gated: Arc<Gated> = Arc::clone(&log);
    let gated: Arc<dyn Log> = gated;
    let (mut journal, _) = LogJournal::open(gated).unwrap();
    journal.persist(Lsn(1_u64), &record(1)).unwrap();
    assert_eq!(flown(&mut journal, |_| {}), [Lsn(1_u64)], "written before it began");

    journal.persist(Lsn(2_u64), &record(2)).unwrap();
    let truncated = flown(&mut journal, |j| {
        j.truncate(Lsn(1_u64)).unwrap();
        j.persist(Lsn(2_u64), &record(3)).unwrap();
    });
    assert_eq!(truncated, [], "its position written again meanwhile");
    assert_eq!(flown(&mut journal, |_| {}), [Lsn(2_u64), Lsn(2_u64)], "both, in order, at the next");

    journal.persist(Lsn(3_u64), &record(4)).unwrap();
    assert_eq!(flown(&mut journal, |j| j.retain(Lsn(1_u64)).unwrap()), [], "a retention meanwhile");
    assert_eq!(flown(&mut journal, |_| {}), [Lsn(3_u64)]);

    journal.persist(Lsn(4_u64), &record(5)).unwrap();
    let mut at_once = Vec::new();
    let after = flown(&mut journal, |j| {
        j.persist(Lsn(5_u64), &record(6)).unwrap();
        j.persist_state(b"view").unwrap();
        at_once = j.sync().unwrap();
    });
    assert_eq!((at_once, after), (vec![Lsn(4_u64), Lsn(5_u64)], Vec::new()), "the state's sync made both durable");

    journal.persist(Lsn(6_u64), &record(7)).unwrap();
    let (mut flushed, mut synced) = (Vec::new(), 0_u64);
    let before = log.syncs();
    let flushed_after = flown(&mut journal, |j| {
        flushed = j.flush().unwrap();
        synced = log.syncs() - before;
    });
    assert_eq!((flushed, synced, flushed_after), (vec![Lsn(6_u64)], 1_u64, Vec::new()), "a flush writing nothing syncs the flying records");
}

/// Verifies: [DESIGN] RULES.md D1635, D25 [VRR §4.3]. A replica alone,
/// its journal a file log on a disk that loses what was not synced, commits
/// a record once its sync returns. A record appended next is not committed
/// while its sync waits on the disk, the driver taking its ticks meanwhile.
/// The replica crashes then. Its journal, opened again from what the disk
/// kept, holds the record committed, and not the one whose sync never
/// returned, which no one was told committed.
#[test]
fn a_crash_while_a_sync_flies_loses_no_commit() {
    let volatile = Arc::new(VolatileFileSystem::new());
    let lasting: Arc<dyn FileSystem> = Arc::<VolatileFileSystem>::clone(&volatile);
    let disk = Arc::new(HeldSyncs::over(Arc::clone(&lasting)));
    let held_disk: Arc<dyn FileSystem> = Arc::<HeldSyncs>::clone(&disk);
    let dir = Path::new("/journal");
    let files = FileLog::create(held_disk, dir, crc32c(), FileLogOptions::default()).unwrap();
    let (journal, _) = LogJournal::open(Arc::new(files)).unwrap();
    let alone = Vr::new(&config(1), ReplicaId(1_u32), options()).unwrap();
    let driver = driven(Box::new(alone), Box::new(journal), &Arc::new(Counted::default()));
    driver.join(Lsn(0_u64)).unwrap();
    let mut committed = None;
    for _ in 0_u32..50_u32 {
        driver.step_inputs().unwrap();
        committed = committed.or_else(|| driver.log().append(b"committed").ok());
    }
    let committed = committed.expect("it serves, and takes the record");
    driver.step_inputs().unwrap();
    assert!(driver.committed() >= committed, "committed once durable");

    disk.hold(true);
    let flying = driver.log().append(b"flying").unwrap();
    let syncing = {
        let durable = Arc::clone(&driver);
        thread::spawn(move || durable.move_durable())
    };
    assert!(disk.until_waited(1, MOST), "its sync waits on the disk");
    let ticking = Arc::clone(&driver);
    let ticked = within(move || (0_u32..30_u32).all(|_| ticking.move_inputs().is_ok()));
    assert_eq!(ticked, Some(true), "ticks taken while the sync waits");
    assert!(driver.committed() < flying, "not committed while its sync waits");

    volatile.crash().unwrap();
    let (reopened, _) = FileLog::open(lasting, dir, &[crc32c()], &[], FileLogOptions::default()).unwrap();
    let (_, recovered) = LogJournal::open(Arc::new(reopened)).unwrap();
    let held = |r: &[u8]| recovered.records.iter().any(|kept| **kept == *r);
    assert!(held(b"committed"), "the record committed is kept: {:?}", recovered.records);
    assert!(!held(b"flying"), "the record whose sync never returned is not");
    disk.hold(false);
    drop(syncing.join().unwrap());
}
