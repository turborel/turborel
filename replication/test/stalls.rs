//! A replica slowed, its driver taking its ticks late. A backup counts its
//! primary's silence in the ticks it took in time (RULES.md D1624), and a
//! statement on a primary whose lease lapsed waits a while for its group
//! to confirm it again (D1623).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use turborel::log::Lsn;
use turborel_replication::driver::{CONFIRM_TICKS, Ticks, Unwatched};
use turborel_replication::{Consensus, Driver, Input, Output, Parts, ReplicaId, Role, Vr};

use crate::common::{config, options};
use crate::driver::{Counted, Stepping, parts};

/// The interval of a tick here, long enough that a loaded machine's
/// scheduling does not lapse a lease meant to hold.
const TICK: Duration = Duration::from_millis(50_u64);

/// Whether `out` sends any frame.
fn sends(out: &[Output]) -> bool {
    out.iter().any(|o| matches!(o, Output::Send { .. }))
}

/// Verifies: [DESIGN] RULES.md D1624 [VRR §4.2]. A backup counts its
/// primary's silence only in the ticks it took in time. Ticks it took late,
/// as its driver did not run, pass time but are no silence. After three
/// view timeouts of them and nine ticks in time it has not timed out, and
/// the tenth has it ask the others for a view change (D1620). Regression
/// test (R-TEST-7). A group whose process stalled past a view timeout, a
/// process starved of a processor or frozen, counted the stall as silence
/// on every backup, and they gave a healthy primary up.
#[test]
fn a_backup_counts_no_silence_in_the_ticks_it_took_late() {
    let mut backup = Vr::new(&config(3), ReplicaId(2_u32), options()).unwrap();
    let mut out = Vec::new();
    backup.step(Input::Opened(Lsn(0_u64)), &mut out);
    out.clear();
    for _ in 0_u32..30_u32 {
        backup.step(Input::LateTick, &mut out);
    }
    for _ in 0_u32..9_u32 {
        backup.step(Input::Tick, &mut out);
    }
    assert!(!sends(&out), "no silence yet past a view timeout: {out:?}");
    backup.step(Input::Tick, &mut out);
    assert!(sends(&out), "a view timeout of ticks in time, and it asks");
}

/// A consensus serving as primary of view 1, its reads confirmed for 2
/// ticks at its first tick, and again at each tick while `confirm` is set,
/// as a quorum's echoes would. At a tick while `stall` is set it takes 15
/// ticks, holding its driver's lock, as a process stalled would.
struct Confirming {
    began: bool,
    confirm: Arc<AtomicBool>,
    stall: Arc<AtomicBool>,
}

impl Consensus for Confirming {
    fn name(&self) -> &'static str {
        "confirming"
    }
    fn step(&mut self, input: Input, out: &mut Vec<Output>) {
        if !matches!(input, Input::Tick | Input::LateTick) {
            return;
        }
        if self.stall.swap(false, Ordering::SeqCst) {
            thread::sleep(TICK * 15_u32);
        } else if !self.began {
            self.began = true;
            out.extend([Output::Lease { ticks: 2_u64 }, Output::Role(Role::Primary { view: 1_u64 })]);
        } else if self.confirm.load(Ordering::SeqCst) {
            out.push(Output::Lease { ticks: 2_u64 });
        }
    }
}

/// Whether a statement on `driver` is confirmed, asked on a thread of its
/// own and none if it gives no answer within 10 seconds.
fn asked(driver: &Arc<Driver>) -> Option<bool> {
    let (told, answer) = mpsc::channel();
    let asking = Arc::clone(driver);
    thread::spawn(move || told.send(asking.confirms_reads_within()));
    answer.recv_timeout(Duration::from_secs(10_u64)).ok()
}

/// Steps `driver`'s inputs from another thread, after `first` ticks, then
/// at each tick for 8, with `before` done before the first step.
fn stepped(driver: &Arc<Driver>, first: u32, before: impl FnOnce() + Send + 'static) -> thread::JoinHandle<()> {
    let later = Arc::clone(driver);
    thread::spawn(move || {
        thread::sleep(TICK * first);
        before();
        for _ in 0_u32..8_u32 {
            later.step_inputs().unwrap();
            thread::sleep(TICK);
        }
    })
}

/// Verifies: [DESIGN] RULES.md D1623, D1417, D1624. A statement on a
/// primary whose lease lapsed while its group's confirmation ran late waits
/// for it, and goes on once it comes. A stall of 15 ticks within the wait
/// counts as one of its ticks, so it still goes on. With no confirmation
/// coming it waits a view timeout and is refused. Regression test
/// (R-TEST-7). Under a loaded machine a confirmation took longer than the
/// lease's margin, and a healthy primary refused its statements at once.
#[test]
fn a_statement_waits_a_while_for_its_lease_confirmed_again() {
    // Its reads are confirmed at each tick until it is seen serving. A
    // lease given at its first tick alone lapsed before it was seen, and
    // was never given again, when a loaded machine had the first turn
    // take that tick and the two after it together.
    let (confirm, stall) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    let consensus: Box<dyn Consensus> = Box::new(Confirming { began: false, confirm: Arc::clone(&confirm), stall: Arc::clone(&stall) });
    let driver = Driver::new(Parts { ticker: Arc::new(Ticks::every(TICK)), ..parts(consensus, Arc::new(Stepping), Arc::new(Unwatched)) });
    let standby = Counted::default();
    let began = Instant::now();
    while driver.confirmed_view().is_none() {
        assert!(began.elapsed() < Duration::from_secs(10_u64), "it serves: {}", driver.describe());
        driver.turn(&standby).unwrap();
        thread::sleep(TICK);
    }
    confirm.store(false, Ordering::SeqCst);
    thread::sleep(TICK * 4_u32);
    assert!(!driver.confirms_reads(), "lapsed, no confirmation come");

    let confirming = Arc::clone(&confirm);
    let turning = stepped(&driver, 2, move || confirming.store(true, Ordering::SeqCst));
    let waited = Instant::now();
    assert_eq!(asked(&driver), Some(true), "confirmed again within a view timeout");
    assert!(waited.elapsed() >= TICK, "it waited for the confirmation");
    turning.join().unwrap();

    confirm.store(false, Ordering::SeqCst);
    thread::sleep(TICK * 4_u32);
    let after = Arc::clone(&confirm);
    let stalling = {
        let later = Arc::clone(&driver);
        thread::spawn(move || {
            thread::sleep(TICK);
            stall.store(true, Ordering::SeqCst);
            later.step_inputs().unwrap();
        })
    };
    let resumed = stepped(&driver, 19, move || after.store(true, Ordering::SeqCst));
    assert_eq!(asked(&driver), Some(true), "a stall within the wait is one of its ticks");
    stalling.join().unwrap();
    resumed.join().unwrap();

    confirm.store(false, Ordering::SeqCst);
    thread::sleep(TICK * 4_u32);
    let refused = Instant::now();
    assert_eq!(asked(&driver), Some(false), "no confirmation within a view timeout");
    let most = TICK * u32::try_from(CONFIRM_TICKS).unwrap();
    assert!(refused.elapsed() >= most, "it waited a view timeout, {:?}", refused.elapsed());
}
