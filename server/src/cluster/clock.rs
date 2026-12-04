//! \[EXTENSION\] The time a cluster node waits by (RULES.md D3113). A node
//! waits on the wall clock. A simulator gives its own, whose waits move its
//! world on, so a run is the same each time its seed is.

use std::sync::Arc;
use std::time::{Duration, Instant};

/// \[EXTENSION\] What a node reads the time from and waits on.
pub trait Clock: Send + Sync {
    /// The time since the clock began.
    fn now(&self) -> Duration;
    /// Waits `time`.
    fn sleep(&self, time: Duration);
}

/// \[EXTENSION\] The wall clock.
pub struct Wall {
    began: Instant,
}

impl Clock for Wall {
    fn now(&self) -> Duration {
        self.began.elapsed()
    }
    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// \[EXTENSION\] The wall clock, begun now.
pub fn wall() -> Arc<dyn Clock> {
    Arc::new(Wall { began: Instant::now() })
}

/// \[EXTENSION\] Whether `time` passed on `clock` since `began`.
pub fn passed(clock: &dyn Clock, began: Duration, time: Duration) -> bool {
    clock.now().saturating_sub(began) >= time
}
