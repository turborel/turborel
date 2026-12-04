//! \[EXTENSION\] The driver's seams (RULES.md D57, R-SAFE-3), each a trait
//! or a part a transport and a host fill. They are where frames arrive
//! (`Inbox`), how time passes (`Ticker`), how a sync waits for its commit
//! (`Wait`), and what is told of what the driver carries out (`Watch`).
//! Ticks of a real interval (`Ticks`) and a wait that blocks (`Blocking`)
//! are built in. The simulator of `turborel-test-support` gives its own.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use turborel::error::Result;

use super::Driver;
use crate::{Configuration, Lsn, Record, ReplicaEvent, ReplicaId};

/// \[EXTENSION\] Frames arrived for a replica, and not yet taken by its
/// driver. A transport puts them here, in the order they arrived, each
/// with when it arrived, so the driver steps them among the ticks of the
/// time it did not run (RULES.md D1423).
#[derive(Default)]
pub struct Inbox {
    frames: Mutex<VecDeque<Arrived>>,
    arrived: Condvar,
}

/// A frame arrived, as whom it came from, its bytes, and when.
pub type Arrived = (ReplicaId, Vec<u8>, Instant);

impl Inbox {
    /// `frame` arrived from `from`, now.
    pub fn push(&self, from: ReplicaId, frame: Vec<u8>) {
        self.push_at(from, frame, Instant::now());
    }

    /// `frame` arrived from `from` at `at`.
    pub fn push_at(&self, from: ReplicaId, frame: Vec<u8>, at: Instant) {
        self.locked().push_back((from, frame, at));
        self.arrived.notify_all();
    }

    /// The frames arrived, oldest first, taken.
    pub fn take(&self) -> Vec<(ReplicaId, Vec<u8>)> {
        self.locked().drain(..).map(|(from, frame, _)| (from, frame)).collect()
    }

    /// The frames arrived, oldest first, each with when it arrived, taken.
    pub fn take_arrived(&self) -> Vec<Arrived> {
        self.locked().drain(..).collect()
    }

    /// Lets go of every frame waiting, as its replica stopped.
    pub fn clear(&self) {
        self.locked().clear();
    }

    /// Waits until a frame waits, or `most` passes.
    pub fn wait(&self, most: Duration) {
        let frames = self.locked();
        if frames.is_empty() {
            drop(self.arrived.wait_timeout(frames, most).unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// The frames, locked. Each change leaves them whole.
    fn locked(&self) -> std::sync::MutexGuard<'_, VecDeque<Arrived>> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// \[EXTENSION\] How time passes for a driver, as the ticks of its
/// consensus due since it last asked.
pub trait Ticker: Send + Sync {
    /// The ticks due since the last call, taken.
    fn take(&self) -> u64;
    /// \[DESIGN\] The ticks due by `at`, when a frame arrived, since the
    /// last call, taken (RULES.md D1423). A driver steps them before the
    /// frame and the others after it. By default it takes none, for a
    /// ticker whose ticks are given between frames, as a simulator's are.
    fn take_before(&self, _at: Instant) -> u64 {
        0
    }
    /// \[DESIGN\] The ticks counted by now, of which `taken` were taken.
    /// Those due are counted too, so a primary's lease lapses on time while
    /// its driver's turns are late (RULES.md D1417). Asked by its
    /// database's reads, it takes no lock. By default it is `taken`.
    fn ticks_now(&self, taken: u64) -> u64 {
        taken
    }
    /// \[DESIGN\] The real time between ticks, if they come in real time.
    /// A statement waits a while in it for its lease to be confirmed again
    /// (RULES.md D1623). By default it is none, for a ticker whose ticks
    /// are given between frames, and a statement does not wait.
    fn period(&self) -> Option<Duration> {
        None
    }
}

/// \[EXTENSION\] Ticks of a real interval, from when they are first taken.
/// The time a node takes to open is no silence from its primary, which
/// could not reach it yet, so none of it counts toward a view timeout.
pub struct Ticks {
    interval: Duration,
    /// When they were first taken.
    began: OnceLock<Instant>,
    /// How many have been taken since.
    taken: Mutex<u64>,
}

impl Ticks {
    /// A tick every `interval`, from when they are first taken.
    pub fn every(interval: Duration) -> Ticks {
        Ticks { interval, began: OnceLock::new(), taken: Mutex::new(0) }
    }

    /// The interval between ticks.
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// The ticks passed from `began` to `at`.
    fn passed(&self, began: Instant, at: Instant) -> u64 {
        let nanos = self.interval.as_nanos().max(1);
        u64::try_from(at.saturating_duration_since(began).as_nanos().checked_div(nanos).unwrap_or(0)).unwrap_or(u64::MAX)
    }

    /// The ticks due by `at` not yet taken, taken. The first call that
    /// `begins` them starts them, taking none.
    fn taken_by(&self, at: Instant, begins: bool) -> u64 {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(&began) = self.began.get() else {
            if begins {
                self.began.get_or_init(Instant::now);
            }
            return 0;
        };
        let passed = self.passed(began, at);
        let due = passed.saturating_sub(*taken);
        *taken = passed.max(*taken);
        due
    }
}

impl Ticker for Ticks {
    fn take(&self) -> u64 {
        self.taken_by(Instant::now(), true)
    }

    fn take_before(&self, at: Instant) -> u64 {
        self.taken_by(at.min(Instant::now()), false)
    }

    fn ticks_now(&self, taken: u64) -> u64 {
        self.began.get().map_or(taken, |&began| self.passed(began, Instant::now()).max(taken))
    }

    fn period(&self) -> Option<Duration> {
        Some(self.interval)
    }
}

/// \[EXTENSION\] How a sync of the driver's log waits for its commit. Each
/// call lets the driver move on a step, or waits for another thread to
/// move it. The sync then looks again.
pub trait Wait: Send + Sync {
    /// Waits a step for `driver`.
    ///
    /// # Errors
    ///
    /// The driver's, moving it on.
    fn wait(&self, driver: &Arc<Driver>) -> Result<()>;
}

/// \[EXTENSION\] The built-in wait. On the thread carrying out the
/// driver's effects (a promotion syncing its abort records, on the
/// driver's apply job), it moves the driver's inputs on itself, waiting up
/// to `most` for a frame. On any other, it waits up to `most` for the
/// driver to move on, which its job does.
pub struct Blocking {
    /// The longest it waits a step.
    pub most: Duration,
}

impl Wait for Blocking {
    fn wait(&self, driver: &Arc<Driver>) -> Result<()> {
        if driver.applying_here() {
            driver.step_inputs()?;
            driver.inbox().wait(self.most);
            return driver.step_inputs();
        }
        driver.wait_changed(self.most);
        Ok(())
    }
}

/// \[EXTENSION\] What a driver tells of what it carries out, for the
/// operator, or a simulator's checks. It is called with the driver's lock
/// held, so it never calls back into the driver (RULES.md R-ERR-4).
pub trait Watch: Send + Sync {
    /// The log through `through` is known committed here, as `log` holds
    /// it after `first`, the records through `first` let go. It is told to
    /// a serving primary, or as records are delivered to the database.
    fn committed(&self, window: (Lsn, Lsn), log: &[Record]);
    /// The database serves as primary of `view`.
    fn serving(&self, view: u64);
    /// The database stopped serving, deposed and opened again.
    fn stopped(&self);
    /// Whether the log kept `record`, appended at `at` in a service ended.
    /// It is unknown if a state transfer installed let the position go first.
    fn outcome(&self, at: Lsn, record: &[u8], kept: Option<bool>);
    /// The consensus reported `event`.
    fn event(&self, event: &ReplicaEvent);
    /// \[EXTENSION\] The database installed a state transfer, holding the
    /// log through `at` (RULES.md D57). By default it does nothing.
    fn installed(&self, _at: Lsn) {}
    /// \[EXTENSION\] A state transfer is fetched from `from` (RULES.md
    /// D57).
    fn fetching(&self, _from: ReplicaId) {}
    /// \[EXTENSION\] A state transfer's request from `from` is answered,
    /// out of the export served (RULES.md D57).
    fn answering(&self, _from: ReplicaId) {}
    /// \[EXTENSION\] The replica is in `epoch`, of `configuration` [VRR
    /// §7]. It is told as the replica opens, and at each reconfiguration.
    /// By default it does nothing.
    fn epoch(&self, _epoch: u64, _configuration: &Configuration) {}
}

/// \[EXTENSION\] A watch that tells nothing.
pub struct Unwatched;

impl Watch for Unwatched {
    fn committed(&self, _window: (Lsn, Lsn), _log: &[Record]) {}
    fn serving(&self, _view: u64) {}
    fn stopped(&self) {}
    fn outcome(&self, _at: Lsn, _record: &[u8], _kept: Option<bool>) {}
    fn event(&self, _event: &ReplicaEvent) {}
}
