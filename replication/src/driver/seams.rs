//! \[EXTENSION\] The driver's seams (RULES.md D57, R-SAFE-3), each a trait
//! or a part a transport and a host fill. They are where frames arrive
//! (`Inbox`, `seams/inbox.rs`), how time passes (`Ticker`), how a sync waits for its commit
//! (`Wait`), and what is told of what the driver carries out (`Watch`).
//! Ticks of a real interval (`Ticks`) and a wait that blocks (`Blocking`)
//! are built in. The simulator of `turborel-test-support` gives its own.

mod inbox;

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use turborel::error::Result;

pub use self::inbox::{Arrived, Inbox};
use super::Driver;
use crate::{Configuration, Lsn, Record, ReplicaEvent, ReplicaId};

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
    /// \[DESIGN\] The state transfer fetched from `from`, of an export of
    /// `bytes`, was refused room by its database's STORAGE.MAX_BYTES, and
    /// waits. A limit of `needs` would admit it, as its database's files
    /// stood (RULES.md D3661). It is told as a fetch is first refused, and
    /// at most once a minute after. By default it does nothing.
    fn transfer_refused(&self, _from: ReplicaId, _bytes: u64, _needs: u64) {}
    /// \[EXTENSION\] The replica is in `epoch`, of `configuration` [VRR
    /// §7]. It is told as the replica opens, and at each reconfiguration.
    /// By default it does nothing.
    fn epoch(&self, _epoch: u64, _configuration: &Configuration) {}
    /// \[EXTENSION\] A state transfer of `member`'s, or asked by it, was
    /// refused, as `refusal` tells (RULES.md D3624). By default it does
    /// nothing.
    fn refused(&self, _member: ReplicaId, _refusal: &StateRefusal) {}
    /// \[DESIGN\] The database, promoted to serve `view`, holds the log
    /// through `holds` of the `op` its primary took over, so it is
    /// promoted once it is given the rest (RULES.md D3804). By default it
    /// does nothing.
    fn serve_waits(&self, _view: u64, _holds: Lsn, _op: Lsn) {}
}

/// \[EXTENSION\] Why a state transfer was refused (RULES.md D3623,
/// D3624).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateRefusal {
    /// Told by the replica asked. Its export's records end at `through`,
    /// before its journal begins after `first`, so its database holds less
    /// than its log let go and a replica installing it could take nothing
    /// after it. The request is left unanswered.
    Behind {
        /// Where the export's records end.
        through: Lsn,
        /// The position before the first record its journal holds.
        first: Lsn,
    },
    /// Told by the replica fetching. The export fetched is not whole, or
    /// cannot be read, as `why` tells. It is let go and fetched again.
    NotWhole {
        /// The refusal's message.
        why: String,
    },
    /// \[DESIGN\] Told by the replica fetching (RULES.md D3802). The
    /// export's records end at `through`, before its journal begins after
    /// `first`, so its database would lack the records between. It is let
    /// go and fetched again, of a later checkpoint.
    Before {
        /// Where the export's records end.
        through: Lsn,
        /// The position before the first record its journal holds.
        first: Lsn,
    },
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
