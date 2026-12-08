//! A history store whose run ends in bounded time. Each step of the ranges
//! client waits a bounded time, but a cluster that never serves again would
//! have a history of hundreds of transactions wait so for each, which no
//! test runner waits out. Once its time is past, or the faults stopped for
//! a node that did not come back, every step is refused at once, so the
//! history ends and the test fails telling which step was stuck.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use turborel_test_support::history::{Key, Level, Outcome, Refused, Store, Value};
use turborel_test_support::ranges::RangesStore;

/// How long a workload's history may run. It is many times what one takes
/// on the slowest runner.
pub const HISTORY_WITHIN: Duration = Duration::from_secs(20 * 60);

/// A store over the ranges whose steps are refused once its time is past
/// or `halted` is set.
pub struct Bounded<'h> {
    inner: RangesStore,
    until: Instant,
    halted: &'h AtomicBool,
    /// Whether a step was refused for it.
    pub cut_short: bool,
}

impl<'h> Bounded<'h> {
    /// `inner`, bounded by `HISTORY_WITHIN` from now and by `halted`.
    pub fn new(inner: RangesStore, halted: &'h AtomicBool) -> Bounded<'h> {
        Bounded { inner, until: Instant::now() + HISTORY_WITHIN, halted, cut_short: false }
    }

    /// A refusal if its time is past or it is halted.
    fn past(&mut self) -> Result<(), Refused> {
        if Instant::now() < self.until && !self.halted.load(Ordering::Acquire) {
            return Ok(());
        }
        self.cut_short = true;
        Err(Refused("the history is cut short".into()))
    }
}

impl Store for Bounded<'_> {
    fn begin(&mut self, session: u64, level: Level) -> Result<(), Refused> {
        self.past()?;
        self.inner.begin(session, level)
    }

    fn read(&mut self, session: u64, key: Key) -> Result<(Option<Value>, i64), Refused> {
        self.past()?;
        self.inner.read(session, key)
    }

    fn write(&mut self, session: u64, key: Key, written: (Value, i64)) -> Result<(), Refused> {
        self.past()?;
        self.inner.write(session, key, written)
    }

    fn read_list(&mut self, session: u64, key: Key) -> Result<Vec<Value>, Refused> {
        self.past()?;
        self.inner.read_list(session, key)
    }

    fn append(&mut self, session: u64, key: Key, element: Value) -> Result<(), Refused> {
        self.past()?;
        self.inner.append(session, key, element)
    }

    fn commit(&mut self, session: u64) -> Outcome {
        if self.past().is_err() {
            self.inner.abort(session);
            return Outcome::Aborted;
        }
        self.inner.commit(session)
    }

    fn abort(&mut self, session: u64) {
        self.inner.abort(session);
    }
}
