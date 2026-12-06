//! \[DESIGN\] The queue of frames waiting for a link to a member, and the
//! count of what every link holds (RULES.md D3303).
//!
//! A frame is held as shared bytes, so one sent to several members, or
//! sent again, is held once, however many queues wait to write it. A frame
//! whose tag a newer one makes useless (`REPLACEABLE`) removes the older
//! of its tag waiting in the same queue, and is put at the end, so it
//! keeps its order after the frames before it. A queue so holds at most
//! one frame of each such tag, whatever its size, and each is let through,
//! as a view change waits on it. Every other frame counts against the
//! queue's bound (`Sends::bound`, REPLICATION.LINK_BYTES), its bytes and
//! what the queue spends to hold it, `HELD`, and one that would pass it
//! is not queued. The first frame is always queued, so a
//! frame larger than the bound still crosses. One not queued is dropped as
//! a frame lost, which the consensus sends again, as a primary sends the
//! records past each backup's acknowledgement at every heartbeat. Drops
//! are counted, and told with their count at most once in `TOLD_EVERY`
//! for each link, so a slow link dropping frame after frame tells few
//! events.
//!
//! The bytes waiting in every queue are counted together in the
//! database's memory budget as `SENDS_RESERVATION`, each frame once
//! however many queues hold it, once the transport serves.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use turborel::error::Result;
use turborel::memory::{MemoryBudget, Reservation};
use turborel_replication::capabilities::replaceable;

/// \[DESIGN\] What the bytes waiting for the links are counted as in the
/// database's memory budget (RULES.md D3303).
pub(super) const SENDS_RESERVATION: &str = "replication sends";
/// \[DESIGN\] What the bytes of messages read in pieces and not yet whole
/// are counted as (RULES.md D3304).
pub(super) const TAKEN_RESERVATION: &str = "replication frames taken";
/// \[DESIGN\] The bytes a queue spends to hold a frame beside the
/// frame's own (RULES.md D3928): its place in the queue, a shared
/// pointer, and the pointer's two counts. Each frame that may not be
/// replaced counts them against the bound with its bytes, so small frames
/// are bounded by what they cost as large ones are, and no count of frames
/// is needed. A queue so holds at most the bound over these bytes, and
/// the scan a replaced frame makes of it stays within a share of a tick
/// small beside the tick's other work.
pub(super) const HELD: usize = size_of::<Arc<[u8]>>().saturating_add(size_of::<usize>().saturating_mul(2));
/// \[DESIGN\] The rate of the link a link's bytes are sized for by
/// default, in bytes a second, a gigabit's (RULES.md D3921). A frame past
/// a link's bound is dropped and sent again at the next heartbeat, so a
/// link need hold no more than it drains between two heartbeats, its rate
/// times their interval, the bandwidth-delay product of a link whose
/// delay is the heartbeat's. A link slower than the rate holds more than
/// it drains, and the excess is sent again anyway. A faster one that
/// still falls behind its sender drops what it could have sent in time,
/// and is given REPLICATION.LINK_BYTES. A gigabit is the slowest link
/// between servers in common use, so the default holds no more than the
/// slowest drains, and a link falls behind only on a network slower than
/// its members.
pub const LINK_RATE: u64 = 125_000_000;
/// The milliseconds in a second.
const MILLIS: u64 = 1_000;

/// \[DESIGN\] The bytes a link holds by default at ticks of `tick`, what
/// one at `LINK_RATE` carries between two heartbeats (RULES.md D3921).
pub fn link_bytes_at(tick: Duration) -> usize {
    let millis = u64::try_from(tick.as_millis()).unwrap_or(u64::MAX).saturating_mul(turborel_replication::vr::HEARTBEAT_TICKS);
    let bytes = LINK_RATE.saturating_mul(millis).checked_div(MILLIS).unwrap_or(0);
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

/// \[DESIGN\] The bytes a link holds by default before its node is
/// given its own, at the default tick.
pub(in crate::replication) fn default_link_bytes() -> usize {
    let tick = u64::try_from(crate::settings::DEFAULT_TICK_MS).unwrap_or(u64::MAX);
    link_bytes_at(Duration::from_millis(tick))
}

/// \[DESIGN\] Bytes held on a database's behalf, counted in its memory
/// budget as one reservation once it is known.
#[derive(Default)]
pub(in crate::replication) struct Counter {
    counted: Mutex<Count>,
}

/// The bytes a counter holds, and where they are counted.
#[derive(Default)]
struct Count {
    bytes: usize,
    reservation: Option<Reservation>,
}

impl Counter {
    /// Counts its bytes in `budget` as `what`, from now on.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub(in crate::replication) fn count_in(&self, budget: &Arc<MemoryBudget>, what: &str) -> Result<()> {
        let mut reservation = budget.reserve(0, what)?;
        let mut count = self.locked();
        reservation.resize_anyway(count.bytes);
        count.reservation = Some(reservation);
        Ok(())
    }

    /// `bytes` more held.
    pub(super) fn add(&self, bytes: usize) {
        let mut count = self.locked();
        count.bytes = count.bytes.saturating_add(bytes);
        count.note();
    }

    /// `bytes` held no more.
    pub(super) fn sub(&self, bytes: usize) {
        let mut count = self.locked();
        count.bytes = count.bytes.saturating_sub(bytes);
        count.note();
    }

    /// The bytes it holds.
    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.locked().bytes
    }

    /// Its count, locked. Each change leaves it whole.
    fn locked(&self) -> std::sync::MutexGuard<'_, Count> {
        self.counted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Count {
    /// Notes its bytes in its reservation, if counted, which takes no lock
    /// of the budget's (`Reservation::resize_anyway`).
    fn note(&mut self) {
        let bytes = self.bytes;
        if let Some(reservation) = self.reservation.as_mut() {
            reservation.resize_anyway(bytes);
        }
    }
}

/// \[DESIGN\] The frames waiting for every link of a transport, counted
/// each once, however many queues hold it (RULES.md D3303).
#[derive(Default)]
pub(super) struct Sends {
    /// How many queues hold each frame, by its bytes' address, which no
    /// other frame has while it is held.
    held: Mutex<BTreeMap<usize, usize>>,
    counter: Counter,
    /// The bytes each link holds, 0 for `default_link_bytes`.
    per_link: AtomicUsize,
}

impl Sends {
    /// Counts the frames waiting in `budget`, from now on.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub(super) fn count_in(&self, budget: &Arc<MemoryBudget>) -> Result<()> {
        self.counter.count_in(budget, SENDS_RESERVATION)
    }

    /// The bytes waiting, each frame once.
    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.counter.bytes()
    }

    /// \[DESIGN\] Bounds each link to `bytes` of frames that may not be
    /// replaced (REPLICATION.LINK_BYTES, RULES.md D3921).
    pub(super) fn bound_links(&self, bytes: usize) {
        self.per_link.store(bytes, Ordering::Release);
    }

    /// \[DESIGN\] The bytes of frames that may not be replaced that each
    /// link's queue holds (REPLICATION.LINK_BYTES, RULES.md D3921).
    pub(super) fn bound(&self) -> usize {
        match self.per_link.load(Ordering::Acquire) {
            0 => default_link_bytes(),
            bytes => bytes,
        }
    }

    /// `frame` held by one more queue, counted if no other held it.
    fn hold(&self, frame: &Arc<[u8]>) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let queues = held.entry(Arc::as_ptr(frame).addr()).or_default();
        *queues = queues.saturating_add(1);
        if *queues == 1 {
            self.counter.add(frame.len());
        }
    }

    /// `frame` held by one queue fewer, no more counted once none holds it.
    fn let_go(&self, frame: &Arc<[u8]>) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let at = Arc::as_ptr(frame).addr();
        let Some(queues) = held.get_mut(&at) else { return };
        *queues = queues.saturating_sub(1);
        if *queues == 0 {
            held.remove(&at);
            self.counter.sub(frame.len());
        }
    }
}

/// \[DESIGN\] The least time between two tellings of a link's drops, as
/// checkpoints overdue are told (RULES.md D3303,
/// `diagnostics::TOLD_EVERY`).
pub(super) const TOLD_EVERY: Duration = turborel::diagnostics::TOLD_EVERY;

/// What became of a frame put in a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Queued {
    /// It waits to be written.
    Waiting,
    /// It was dropped, past the bound. `told` holds the frames the link
    /// dropped since it last told, this one among them, when they are to
    /// be told now, none within `TOLD_EVERY` of the last telling.
    Dropped {
        /// The drops to tell now, if any.
        told: Option<u64>,
    },
}

/// \[DESIGN\] The frames waiting for the link to one member (RULES.md
/// D3303).
pub(super) struct Queue {
    waiting: Mutex<Waiting>,
    ready: Notify,
    sends: Arc<Sends>,
}

/// A queue's frames, and the bytes those that may not be replaced hold
/// and cost.
#[derive(Default)]
struct Waiting {
    frames: VecDeque<Arc<[u8]>>,
    kept: usize,
    /// The frames dropped since the drops were last told.
    dropped: u64,
    /// When the drops were last told.
    told: Option<Instant>,
}

impl Waiting {
    /// Counts a frame dropped at `now`, and gives the drops to tell if
    /// none were told within `TOLD_EVERY`.
    fn dropped_at(&mut self, now: Instant) -> Option<u64> {
        self.dropped = self.dropped.saturating_add(1);
        if self.told.is_some_and(|at| now.saturating_duration_since(at) < TOLD_EVERY) {
            return None;
        }
        self.told = Some(now);
        Some(std::mem::take(&mut self.dropped))
    }
}

impl Queue {
    /// An empty queue, its frames counted in `sends`.
    pub(super) fn new(sends: Arc<Sends>) -> Arc<Queue> {
        Arc::new(Queue { waiting: Mutex::default(), ready: Notify::new(), sends })
    }

    /// Puts `frame` at the end, the older of its tag removed if a newer one
    /// makes them useless, or drops it if it may not be replaced and would
    /// take what such frames hold, with what holding them costs (`HELD`),
    /// past `bound` bytes.
    pub(super) fn push(&self, frame: Arc<[u8]>, bound: usize) -> Queued {
        self.push_at(frame, bound, Instant::now())
    }

    /// Puts `frame` as `push` does, the drops told as of `now`.
    pub(super) fn push_at(&self, frame: Arc<[u8]>, bound: usize, now: Instant) -> Queued {
        let mut waiting = self.locked();
        if let Some(tag) = replaceable(&frame) {
            let (older, kept): (VecDeque<_>, VecDeque<_>) = waiting.frames.drain(..).partition(|f| f.first() == Some(&tag));
            waiting.frames = kept;
            for f in &older {
                self.sends.let_go(f);
            }
        } else {
            let after = waiting.kept.saturating_add(frame.len()).saturating_add(HELD);
            if waiting.kept > 0 && after > bound {
                return Queued::Dropped { told: waiting.dropped_at(now) };
            }
            waiting.kept = after;
        }
        self.sends.hold(&frame);
        waiting.frames.push_back(frame);
        drop(waiting);
        self.ready.notify_one();
        Queued::Waiting
    }

    /// The first frame waiting, taken.
    fn pop(&self) -> Option<Arc<[u8]>> {
        let mut waiting = self.locked();
        let frame = waiting.frames.pop_front()?;
        if replaceable(&frame).is_none() {
            waiting.kept = waiting.kept.saturating_sub(frame.len()).saturating_sub(HELD);
        }
        self.sends.let_go(&frame);
        Some(frame)
    }

    /// The first frame waiting, taken, waiting for one up to `tick`, and
    /// none if none came within it.
    pub(super) async fn next(&self, tick: Duration) -> Option<Arc<[u8]>> {
        let next = async {
            loop {
                if let Some(frame) = self.pop() {
                    return frame;
                }
                // A frame put after the look and before the wait leaves the
                // notice stored, so the wait ends at once.
                self.ready.notified().await;
            }
        };
        tokio::time::timeout(tick, next).await.ok()
    }

    /// Its frames, locked. Each change leaves them whole.
    fn locked(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Queue {
    /// A queue let go, as its member left, no more holds its frames.
    fn drop(&mut self) {
        let frames = std::mem::take(&mut self.locked().frames);
        for f in &frames {
            self.sends.let_go(f);
        }
    }
}

#[cfg(test)]
mod tests;
