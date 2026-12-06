//! A replica's liveness through its driver (RULES.md D1423, D1425). A
//! pause of its own, or its database's work however long, starts no view
//! change while its primary is heard, and a primary goes on beating while
//! its database is promoted.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use turborel::db::{Database, OpenOptions, Standby, StateSource};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::error::{Code, Result, SqlError};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::{JobPolicy, JobState};
use turborel_replication::driver::{APPLY_LABEL, Blocking, Inbox, Ticker, Ticks, Unwatched};
use turborel_replication::{
    Consensus, Driver, DriverJob, GroupLogs, Input, LogJournal, Output, Parts, ReplicaId, Role, Transport, Vr, WholeFiles,
};
use turborel_test_support::replication::configuration;

use crate::common::options;

/// The interval of a tick, as REPLICATION.TICK_MS gives it by default.
const TICK: Duration = Duration::from_millis(100_u64);

/// The ticks of a pause, three view timeouts.
const PAUSE: u64 = 30;

/// A transport that keeps whom each frame went to.
struct Heard(Vec<ReplicaId>, Mutex<Vec<ReplicaId>>);

impl Heard {
    /// Of `members`, having sent nothing.
    fn of(members: &[u32]) -> Arc<Heard> {
        Arc::new(Heard(members.iter().map(|&m| ReplicaId(m)).collect(), Mutex::default()))
    }

    /// The frames sent to `to`.
    fn to(&self, to: u32) -> usize {
        self.1.lock().unwrap().iter().filter(|&&r| r == ReplicaId(to)).count()
    }
}

impl Transport for Heard {
    fn send(&self, to: ReplicaId, _frame: &[u8]) -> Result<()> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner).push(to);
        Ok(())
    }
    fn members(&self) -> Vec<ReplicaId> {
        self.0.clone()
    }
}

/// The ticks of a pause of `PAUSE` ticks that began at `began`, each due
/// a `TICK` after the one before.
struct Paused {
    began: Instant,
    taken: AtomicU64,
}

impl Ticker for Paused {
    fn take(&self) -> u64 {
        PAUSE.saturating_sub(self.taken.swap(PAUSE, Ordering::SeqCst))
    }
    fn take_before(&self, at: Instant) -> u64 {
        let ticks = at.saturating_duration_since(self.began).as_millis().checked_div(TICK.as_millis()).unwrap();
        let by = u64::try_from(ticks).unwrap().min(PAUSE);
        by.saturating_sub(self.taken.fetch_max(by, Ordering::SeqCst))
    }
}

/// A tick at every turn.
struct EveryTurn;

impl Ticker for EveryTurn {
    fn take(&self) -> u64 {
        1_u64
    }
}

/// A VR replica deposed as its database is first opened, its database
/// opened again, as a primary's is as a view change ends its service.
struct Deposed(Vr, bool);

impl Consensus for Deposed {
    fn name(&self) -> &'static str {
        "deposed"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        let opened = matches!(input, Input::Opened(_));
        self.0.step(input, out);
        if opened && !self.1 {
            self.1 = true;
            out.push(Output::Role(Role::Backup));
        }
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
}

/// A standby whose promotion and opening again wait until it is let go,
/// as a database's can take longer than a view timeout.
#[derive(Default)]
struct Slow(AtomicU64, Mutex<bool>, Condvar);

impl Slow {
    /// Waits until it is let go.
    fn hold(&self) {
        self.0.fetch_add(1_u64, Ordering::SeqCst);
        let mut free = self.1.lock().unwrap();
        while !*free {
            free = self.2.wait(free).unwrap();
        }
    }

    /// Waits until its work has begun.
    fn begun(&self) {
        while self.0.load(Ordering::SeqCst) == 0_u64 {
            thread::sleep(Duration::from_millis(1_u64));
        }
    }

    /// Lets its work end.
    fn let_go(&self) {
        *self.1.lock().unwrap() = true;
        self.2.notify_all();
    }
}

impl Standby for Slow {
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        Ok(records.last().transpose()?.map_or(Lsn(0_u64), |(at, _)| at))
    }
    fn promote(&self, _log: Arc<dyn Log>) -> Result<()> {
        self.hold();
        Ok(())
    }
    fn depose(&self) -> Result<()> {
        Ok(())
    }
    fn reopen(&self) -> Result<Lsn> {
        self.hold();
        Ok(Lsn(0_u64))
    }
    fn export(&self) -> Result<Box<dyn StateSource>> {
        Err(SqlError::new(Code::Api, "[TOOL] nothing to export"))
    }
    fn import(&self, _: Box<dyn StateSource>) -> Result<Lsn> {
        Err(SqlError::new(Code::Api, "[TOOL] nothing to import"))
    }
    fn retire(&self) -> Result<()> {
        Ok(())
    }
}

/// Replicas 1, 2 and 3.
fn group() -> Vec<turborel_replication::Member> {
    configuration(&[ReplicaId(1_u32), ReplicaId(2_u32), ReplicaId(3_u32)])
}

/// A driver of `consensus`, its ticks `ticker`'s, sending by `transport`,
/// its journal in memory, and its inbox.
fn driven(consensus: Box<dyn Consensus>, ticker: Arc<dyn Ticker>, transport: Arc<Heard>) -> (Arc<Driver>, Arc<Inbox>) {
    let (journal, _) = LogJournal::open(Arc::new(MemoryLog::new())).unwrap();
    let inbox = Arc::new(Inbox::default());
    let driver = Driver::new(Parts {
        consensus,
        journal: Box::new(journal),
        first: Lsn(0_u64),
        records: Vec::new(),
        delivered: Lsn(0_u64),
        retain_bytes: u64::MAX,
        transport,
        inbox: Arc::clone(&inbox),
        ticker,
        wait: Arc::new(Blocking { most: Duration::from_millis(1_u64) }),
        watch: Arc::new(Unwatched),
        transfer: Arc::new(WholeFiles::new(Arc::new(MemoryFileSystem::new()), PathBuf::from("/transfer"))),
    });
    (driver, inbox)
}

/// The heartbeats replica 1, primary of view 0, sends replica 2 over a
/// pause, one each two ticks. Replica 3 answers each, so a quorum echoes
/// the primary and it never falls silent (RULES.md D4182).
fn heartbeats() -> Vec<Vec<u8>> {
    let mut primary = Vr::new(&group(), ReplicaId(1_u32), options()).unwrap();
    let mut answering = Vr::new(&group(), ReplicaId(3_u32), options()).unwrap();
    answering.step(Input::Opened(Lsn(0_u64)), &mut Vec::new());
    let mut out = Vec::new();
    primary.step(Input::Opened(Lsn(0_u64)), &mut out);
    for _ in 0..PAUSE {
        let from = out.len();
        primary.step(Input::Tick, &mut out);
        let to_three: Vec<Vec<u8>> = out[from..]
            .iter()
            .filter_map(|o| if let Output::Send { to: ReplicaId(3_u32), frame } = o { Some(frame.to_vec()) } else { None })
            .collect();
        let mut answers = Vec::new();
        for frame in to_three {
            answering.step(Input::Received { from: ReplicaId(1_u32), frame }, &mut answers);
        }
        for answer in answers {
            if let Output::Send { to: ReplicaId(1_u32), frame } = answer {
                primary.step(Input::Received { from: ReplicaId(3_u32), frame: frame.to_vec() }, &mut Vec::new());
            }
        }
    }
    out.into_iter().filter_map(|o| if let Output::Send { to: ReplicaId(2_u32), frame } = o { Some(frame.to_vec()) } else { None }).collect()
}

/// The frames replica 3, a backup hearing nothing for the pause, sends
/// replica 2. The first asks for a view change (RULES.md D1620).
fn asked() -> Vec<Vec<u8>> {
    let mut alone = Vr::new(&group(), ReplicaId(3_u32), options()).unwrap();
    let mut out = Vec::new();
    alone.step(Input::Opened(Lsn(0_u64)), &mut out);
    for _ in 0..PAUSE {
        alone.step(Input::Tick, &mut out);
    }
    out.into_iter().filter_map(|o| if let Output::Send { to: ReplicaId(2_u32), frame } = o { Some(frame.to_vec()) } else { None }).collect()
}

/// A backup, replica 2, deposed first if `deposed`, whose driver did not
/// run for a pause that began at `began`, joined to a database holding
/// nothing, and its inbox.
fn paused(deposed: bool, began: Instant) -> (Arc<Driver>, Arc<Inbox>) {
    let vr = Vr::new(&group(), ReplicaId(2_u32), options()).unwrap();
    let consensus: Box<dyn Consensus> = if deposed { Box::new(Deposed(vr, false)) } else { Box::new(vr) };
    let ticks = Arc::new(Paused { began, taken: AtomicU64::new(0_u64) });
    let (driver, inbox) = driven(consensus, ticks, Heard::of(&[1, 2, 3]));
    driver.join(Lsn(0_u64)).unwrap();
    (driver, inbox)
}

/// `frames` arrived in `inbox` from replica 1 during the pause that began
/// at `began`, the first a tick into it and one each two ticks after.
fn arrived(inbox: &Inbox, frames: Vec<Vec<u8>>, began: Instant) {
    for (k, frame) in (1_u32..).step_by(2).zip(frames) {
        inbox.push_at(ReplicaId(1_u32), frame, began + TICK * k);
    }
}

/// Whether `driver`'s replica is normal in view 0.
fn in_view_0(driver: &Driver) -> bool {
    driver.describe().contains("view: 0, status: Normal")
}

/// Verifies: [DESIGN] RULES.md D1423 [VRR §4.2]. A backup whose driver did
/// not run for three view timeouts, its primary's heartbeats arriving
/// meanwhile, steps each after the ticks due before it arrived. So it
/// counts its primary's silence from the last and stays in its view. The
/// same pause with no frame from its primary counts as one tick of
/// silence, as the backup could hear nothing while it did not run (RULES.md
/// D1624). So it is not willing when the other backup asks for a view
/// change after its own timeout (D1620), and it stays in its view. Ticks of
/// a real interval take those due by a time, never past now. Regression
/// test (R-TEST-7). Frames were stepped before every tick, so a pause
/// longer than the view timeout started a view change, and a group under
/// load changed views again and again.
#[test]
fn a_replica_paused_while_its_primary_is_heard_keeps_its_view() {
    let began = Instant::now();
    let (heard, inbox) = paused(false, began);
    let frames = heartbeats();
    assert_eq!(frames.len(), 15_usize, "one each two ticks");
    arrived(&inbox, frames, began);
    heard.move_on().unwrap();
    assert!(in_view_0(&heard), "{}", heard.describe());

    let (silent, others) = paused(false, began);
    let asking = asked().swap_remove(0);
    others.push_at(ReplicaId(3_u32), asking, began + TICK * 20_u32);
    silent.move_on().unwrap();
    assert!(in_view_0(&silent), "its pause is one tick of silence: {}", silent.describe());

    let ticks = Ticks::every(Duration::from_millis(1_u64));
    assert_eq!(ticks.take_before(Instant::now()), 0_u64, "none before the first take");
    assert_eq!(ticks.take(), 0_u64);
    thread::sleep(Duration::from_millis(5_u64));
    let started = Instant::now().checked_sub(Duration::from_secs(1_u64)).unwrap();
    assert_eq!(ticks.take_before(started), 0_u64, "none due before they began");
    let hour = Instant::now() + Duration::from_secs(3600_u64);
    assert!((1_u64..1000_u64).contains(&ticks.take_before(hour)), "those due by now, never later");
}

/// Verifies: [DESIGN] RULES.md D1425. A backup deposed, its database
/// opened again for longer than three view timeouts on a thread of its
/// own (`Driver::carry_out`), moves its inputs on meanwhile
/// (`Driver::move_on`), hears its primary and keeps its view. A primary
/// whose database is promoted as long sends its heartbeats meanwhile.
/// Regression test (R-TEST-7). One job did both, so the replica heard
/// nothing while its database opened again. It then started a view change
/// as it came back, deposing the next primary, whose opening again did the
/// same.
#[test]
fn a_replica_hears_its_primary_while_its_database_opens_again() {
    let began = Instant::now();
    let (backup, inbox) = paused(true, began);
    assert!(backup.owes(), "deposed, its database to be opened again");
    let slow = Arc::new(Slow::default());
    let opening = {
        let (carried, standby) = (Arc::clone(&backup), Arc::clone(&slow));
        thread::spawn(move || carried.carry_out(&*standby))
    };
    slow.begun();
    arrived(&inbox, heartbeats(), began);
    backup.move_on().unwrap();
    assert!(in_view_0(&backup), "{}", backup.describe());
    slow.let_go();
    opening.join().unwrap().unwrap();
    assert!(!backup.owes() && in_view_0(&backup));

    let sent = Heard::of(&[1, 2, 3]);
    let (primary, _) = driven(Box::new(Vr::new(&group(), ReplicaId(1_u32), options()).unwrap()), Arc::new(EveryTurn), Arc::clone(&sent));
    primary.join(Lsn(0_u64)).unwrap();
    let promotion = Arc::new(Slow::default());
    let promoting = {
        let (carried, standby) = (Arc::clone(&primary), Arc::clone(&promotion));
        thread::spawn(move || carried.carry_out(&*standby))
    };
    promotion.begun();
    // No backup answers it, and it beats through a view timeout less a
    // tick, well before it would fall silent (RULES.md D4182).
    for _ in 1..options().view_timeout_ticks {
        primary.move_on().unwrap();
    }
    assert!(sent.to(2) >= 4 && sent.to(3) >= 4, "a heartbeat each two ticks while it was promoted");
    promotion.let_go();
    promoting.join().unwrap().unwrap();
    assert_eq!(primary.serving(), Some(0_u64));
}

/// Verifies: [DESIGN] RULES.md D1425, D55. A driver's jobs
/// (`DriverJob::add`). The one moving its inputs on carries out none of
/// what its database is asked, and asks for `turborel-replica-apply`,
/// which promotes it. Regression test (R-TEST-7). One job did both.
#[test]
fn a_drivers_database_work_is_its_own_job() {
    let vr = Vr::new(&configuration(&[ReplicaId(1_u32)]), ReplicaId(1_u32), options()).unwrap();
    let (driver, _) = driven(Box::new(vr), Arc::new(EveryTurn), Heard::of(&[1]));
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log_storage(Box::new(GroupLogs::of(Arc::clone(&driver)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    driver.join(holds).unwrap();
    let job = DriverJob::add(&db, &driver, Duration::from_millis(10_u64)).unwrap();
    let turn = || {
        db.request_job(job, Duration::ZERO);
        db.run_due().unwrap();
    };
    turn();
    assert!(driver.owes(), "the inputs' job carried out nothing");
    let apply = db.jobs().into_iter().find(|j| j.label == APPLY_LABEL).unwrap();
    assert_eq!((apply.state, apply.runs), (JobState::Due, 0_u64));
    for _ in 0_u32..20_u32 {
        turn();
    }
    assert_eq!(driver.serving(), Some(0_u64));
}
